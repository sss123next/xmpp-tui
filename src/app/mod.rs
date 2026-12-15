//! Приложение: App, команды, скролл, рендер.
//!
//! Выделено из `tui.rs` в ходе рефакторинга Phase 3.

use std::collections::{HashMap, HashSet};
use crate::xmpp::bare_key;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::process::Command as StdCommand;
use std::cell::Cell;
use ratatui::{
    layout::{Constraint, Direction, Layout, Margin, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap, Clear},
    Terminal,
};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tui_textarea::{CursorMove, TextArea};
use xmpp_parsers::jid::Jid;
use crate::buffer::{BufferKind, BufferManager};
use crate::completion::{self, TabState};
use crate::config::UiConfig;
use crate::history::{self, History};
use crate::spell::SpellChecker;
use crate::terminal::{render_with_sync, TerminalCapabilities, notify_osc777};
use crate::mam::{MamConfig, MamEngine, MamEvent, MamUserCmd};
use crate::theme::Theme;
use crate::xmpp::{XmppCommand, XmppEvent};

pub mod commands;
pub use commands::*;

/// Высота строки ввода (строк).
/// Минимальная высота поля ввода (строк).
pub const INPUT_HEIGHT: u16 = 3;

/// Вычислить высоту поля ввода: не меньше INPUT_HEIGHT, не больше
/// input_expand_pct% от высоты терминала. Расширяется под содержимое.
pub fn input_lines_to_height(lines: usize, expand_pct: u16, total_height: u16) -> u16 {
    let min_h = INPUT_HEIGHT;
    let max_h = (total_height as u16 * expand_pct.min(99).max(1) / 100).max(min_h);
    let want = lines as u16 + 1; // +1 for widget border/padding
    want.clamp(min_h, max_h)
}

#[cfg(test)]
mod tests_input_height {
    use super::*;

    #[test]
    fn test_input_lines_to_height_few_lines_stays_at_minimum() {
        // 2 строки в терминале 40 строк — должно быть INPUT_HEIGHT (3)
        let h = input_lines_to_height(2, 30, 40);
        assert_eq!(h, 3, "мало строк → минимальная высота");
    }

    #[test]
    fn test_input_lines_to_height_many_lines_expands_up_to_pct() {
        // 50 строк в терминале 40 строк, 30% = 12 → clamp(3, 12, 51) = 12
        let h = input_lines_to_height(50, 30, 40);
        assert_eq!(h, 12, "30% от 40 = 12");
    }

    #[test]
    fn test_input_lines_to_height_pct_clamped_99_and_1() {
        // 0% → принудительно 1%: 1% от 100 = 1, но max_h >= min_h (3)
        let h = input_lines_to_height(5, 0, 100);
        assert_eq!(h, 3, "pct < 1 зажимается в 1%, но min_h=3");
        // 200% → принудительно 99%: 99% от 100 = 99
        let h = input_lines_to_height(200, 200, 100);
        assert_eq!(h, 99, "pct > 99 зажимается в 99%");
    }

    #[test]
    fn test_input_lines_to_height_small_terminal() {
        // Терминал 5 строк, 30% → 1, но min_h=3
        let h = input_lines_to_height(10, 30, 5);
        assert_eq!(h, 3, "даже на маленьком экране не меньше INPUT_HEIGHT");
    }

    #[test]
    fn test_input_lines_to_height_want_less_than_min() {
        // 1 строка текста → want=2, но min_h=3
        let h = input_lines_to_height(1, 50, 100);
        assert_eq!(h, 3, "want меньше min → min");
    }
}
/// Высота строки статуса.
pub const STATUS_HEIGHT: u16 = 1;

/// Сколько молчания гасит индикатор «печатает» (XEP-0085).
///
/// Клиент, который печатает, обязан повторять `composing` не реже раза в
/// полминуты, поэтому отметка старше минуты означает «молчит», а не «забыл
/// прислать `paused`». Ждать `paused` без срока нельзя: у собеседника могли
/// убить процесс или оборвать соединение, и «печатает…» висело бы до конца
/// сессии.
pub const TYPING_TIMEOUT: Duration = Duration::from_secs(60);

/// Счётчик для уникальных ID upload-запросов.
static UPLOAD_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Статус присутствия в ростере.
///
/// Порядок вариантов — не «слабше → сильнее», а «мало тревоги → много
/// тревоги»: ростер показывает самое настойчивое из состояний живых
/// ресурсов контакта, и `Dnd` обязан перекрывать `Online` (человек на
/// встрече, даже если второй девайс бодр). `Offline` — младший: он
/// означает «живых ресурсов не осталось», то есть пустой список.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RosterPresence {
    Offline,
    Online,
    Xa,
    Away,
    Dnd,
}

/// Иконка присутствия перед ником.
pub fn presence_icon(p: RosterPresence) -> &'static str {
    match p {
        RosterPresence::Online => "● ",
        RosterPresence::Away => "○ ",
        RosterPresence::Dnd => "⛔ ",
        RosterPresence::Xa => "◐ ",
        RosterPresence::Offline => "– ",
    }
}

/// Имя `@type` presence-станции на языке протокола — для журнала. `Debug`
/// выдал бы `Subscribed` там, где на проводе `subscribed`.
pub fn presence_type_name(t: &xmpp_parsers::presence::Type) -> &'static str {
    use xmpp_parsers::presence::Type;
    match t {
        Type::None => "available",
        Type::Error => "error",
        Type::Probe => "probe",
        Type::Subscribe => "subscribe",
        Type::Subscribed => "subscribed",
        Type::Unavailable => "unavailable",
        Type::Unsubscribe => "unsubscribe",
        Type::Unsubscribed => "unsubscribed",
    }
}

/// Причина отказа из `<error/>`: поля для ошибки у `Presence` нет, станция
/// несёт её в `payloads`. Конфликт ника (`conflict`, XEP-0045 §7.3) обязан
/// называться своим именем — «presence error» без условия человеку не говорит
/// ничего, а разбирать `StanzaError` нельзя: он падает на станции, где сервер
/// добавил что-то не то, а ронять из-за этого приём событий нельзя.
pub fn presence_error_text(pres: &xmpp_parsers::presence::Presence) -> String {
    const STANZA_NS: &str = "urn:ietf:params:xml:ns:xmpp-stanzas";
    let Some(err) = pres.payloads.iter().find(|el| el.name() == "error") else {
        return "no <error/> payload".to_string();
    };
    let condition = err
        .children()
        .find(|c| c.ns() == STANZA_NS && c.name() != "text")
        .map(|c| c.name().to_string());
    let note = err
        .children()
        .find(|c| c.name() == "text")
        .map(|c| c.text())
        .unwrap_or_default();
    let note = note.trim();
    match (condition, note.is_empty()) {
        (Some(c), true) => c,
        (Some(c), false) => format!("{c}: {note}"),
        (None, true) => "undefined condition".to_string(),
        (None, false) => note.to_string(),
    }
}

/// Запись в ростере: отображаемое имя + JID для отправки.
#[derive(Debug, Clone)]
pub struct RosterEntry {
    pub jid: String,
    pub display: String,
    pub presence: RosterPresence,
    /// Группы контакта из IQ-ростера (RFC 6121).
    pub groups: Vec<String>,
    /// Читаемое имя из ростера (RFC 6121 §2.1.1). Если не задано — вместо
    /// него используется узел JID.
    pub roster_name: Option<String>,
}

/// Нормализовать голый JID: нижний регистр для localpart и домена
/// (RFC 7622 §3.1 — case-insensitive comparison). Ключ ростера
/// строится через эту функцию, чтобы `RIM@example.org` и `rim@example.org`
/// не плодили дубли.
pub fn roster_key(jid: &str) -> String {
    jid.to_lowercase()
}

/// Участник MUC-комнаты: ник и то, что сообщил `<item/>` в последнем
/// присутствии (XEP-0045 §8.5). Поля `None`, если сервер их не раскрыл — в
/// анонимной комнате `jid` не видит никто, кроме модераторов, а `role`
/// отсутствует у ушедших.
#[derive(Debug, Clone, PartialEq)]
pub struct Occupant {
    pub nick: String,
    pub jid: Option<String>,
    pub affiliation: Option<String>,
    pub role: Option<String>,
}

/// Элемент контекстного меню.
#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: &'static str,
    pub action: MenuAction,
}

/// Действие контекстного меню.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    CopyFormatted,
    CopyRaw,
    Reply,
    Quote,
    OpenUrl,
}

/// Контекстное меню (правый клик).
#[derive(Debug)]
pub struct ContextMenu {
    pub visible: bool,
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub x: u16,
    pub y: u16,
    /// JID/URL под курсором, если есть.
    pub target: Option<String>,
    /// Текст кликнутой строки лога без метки времени. Нужен для «Quote»: без
    /// него цитировалось только то, что под курсором (JID/URL), а на обычном
    /// сообщении — то есть почти всегда — поле ввода оставалось пустым.
    pub line: Option<String>,
}

impl ContextMenu {
    pub fn new() -> Self {
        Self {
            visible: false,
            items: Vec::new(),
            selected: 0,
            x: 0,
            y: 0,
            target: None,
            line: None,
        }
    }
}

/// Куда направлен фокус клавиатуры.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Roster,
    Input,
}

/// Параметры MAM-запроса для RSM-продолжения (хранятся на время пагинации).
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct MamLastParams {
    max: u32,
    start: Option<i64>,
    end: Option<i64>,
    groupchat: bool,
    no_with_filter: bool,
    /// None → нет `before`.
    /// Some("") → `<before/>` (последняя страница).
    /// Some(cursor) → `<before>cursor</before>` (назад от курсора).
    rsm_before: Option<String>,
}

/// Приложение TUI.
pub struct App {
    pub buffers: BufferManager,
    pub roster: HashMap<String, RosterEntry>,
    pub input: TextArea<'static>,
    pub connected: bool,
    /// SQLite история сообщений. `None` — хранилище не открылось (старт без
    /// истории возможен, но `/search`, подгрузка `recent` и команды истории
    /// тогда просто молчат). Хранилище thread-safe через Mutex, снаружи
    /// XMPP-задачи — только чтение.
    pub history: Option<Arc<Mutex<History>>>,
    pub jid: String,
    pub current_target: Option<String>,
    pub roster_offset: usize,
    /// Высота ростера в строках на последнем рендере (для авто-скролла).
    pub roster_visible_height: Cell<usize>,
    /// Какой элемент ростера выделен (индекс в сгруппированном списке).
    pub roster_selected: usize,
    /// Фокус ввода: ростер или поле ввода.
    pub focus: FocusTarget,
    pub last_typed: Instant,
    pub composing_sent: bool,
    /// Кто из контактов печатает прямо сейчас (XEP-0085 `composing`) и когда
    /// это заметили, по голому JID.
    ///
    /// Индикатор, а не строка в буфере: «печатает…» описывает текущую минуту
    /// разговора, а не событие, которое стоит перечитывать через неделю.
    pub typing: Vec<(String, Instant)>,
    pub spell_checker: Option<SpellChecker>,
    /// Текст и стиль, на которых последний раз считалась подсветка
    /// орфографии (`None` — ещё не считалась). `update_spell_highlights`
    /// зовётся каждым витком цикла рисования — на каждый тик, каждое событие
    /// XMPP и каждый сигнал, — а ответ зависит только от этих двух величин.
    pub spell_highlights_for: Option<(Vec<String>, Style)>,
    /// Настройки `[ui]`: ширина ростера, tab bar, мышь, send_mood.
    pub ui: UiConfig,
    pub context_menu: ContextMenu,
    /// Терминал в фокусе (для нотификаций).
    pub focused: bool,
    /// Участники комнат MUC (room_jid → список участников в порядке появления).
    pub room_occupants: std::collections::HashMap<String, Vec<Occupant>>,
    /// Текущая цветовая тема.
    pub theme: Theme,
    /// История отправленных сообщений (ring buffer).
    pub input_history: Vec<String>,
    /// Текущая позиция в истории (None = свежий ввод).
    pub history_pos: Option<usize>,
    /// Состояние Tab-completion.
    pub tab_state: Option<TabState>,
    /// JID-кандидаты для автодополнения (ростер + недавние).
    pub jid_candidates: Vec<String>,
    /// Настроения контактов (XEP-0107). Ключ — голый JID, как у
    /// `RosterEntry::jid`: `mood` приходит с ресурсом, а настроение у
    /// человека одно, и ростер ищет именно по голому адресу.
    /// Живые ресурсы контактов: голый JID → список `(ресурс, состояние)` в
    /// порядке прихода. Ростер ключуется голым JID, а presence приходит с
    /// ресурсом — без этой таблицы уход одного девайса гасил контакт целиком,
    /// а `show` умершего ресурса вечно висел на строке. См. [`App::presence_of`].
    pub contact_resources:
        std::collections::HashMap<String, Vec<(String, RosterPresence)>>,
    pub contact_moods: std::collections::HashMap<String, String>,
    /// Текущее собственное настроение (XEP-0107).
    pub own_mood: Option<String>,
    /// Stream Management (XEP-0198) активен.
    pub sm_active: bool,
    /// Последнее подключение через SM resume.
    pub sm_resumed: bool,
    /// OX (XEP-0373) — подпись сообщений активна.
    pub ox_active: bool,
    /// OX (XEP-0373) — отпечаток собственного публичного ключа.
    pub ox_fingerprint: Option<String>,
    /// OX (XEP-0373) — кэшированные ключи контактов: (jid, fingerprint).
    pub ox_cached_keys: Vec<(String, String)>,
    /// OX (XEP-0373) — результат последней проверки подписи по JID отправителя.
    /// Используется для показа 🔑/⚠ на сообщениях в чате.
    pub ox_sig_status: std::collections::HashMap<String, bool>,
    /// Команда `/quit` попросила завершиться. Цикл `run_loop` смотрит на этот
    /// флаг и выходит штатно, через `TerminalGuard::restore`: `process::exit`
    /// минует и restore, и `Drop`, оставляя терминал в raw mode и alternate
    /// screen.
    pub quit_requested: bool,
    /// Канал для отправки команд в XMPP-задачу. `None` — до первого вызова
    /// `run_loop`; после инициализации живёт всё время сессии.
    pub cmd_tx: Option<mpsc::UnboundedSender<XmppCommand>>,
    /// MAM-движок: управляет RSM-пагинацией, чанкованием, расширением.
    pub mam_engine: MamEngine,
    /// TOFU: ожидание подтверждения сертификата сервера.
    /// `Some((host, fingerprint))` — диалог в процессе; main loop обрабатывает
    /// `y`/`n`/`Esc` для отправки TofuResponse.
    pub tofu_challenge: Option<(String, String)>,
    /// PEP-букмарки (XEP-0402). Обновляется из `XmppEvent::BookmarksUpdated`.
    pub bookmarks: Vec<crate::xep_0402::Bookmark>,
    /// Ожидание подтверждения `/mam history --all` (полная синхронизация).
    /// `Some(buf_idx)` — пользователь набрал команду, ждёт того же снова.
    /// При втором вводе — начинаем синхронизацию.
    pub mam_sync_pending: Option<usize>,
    /// Режим поиска по буферу (Ctrl+F).
    pub search_active: bool,
    /// Текущий поисковый запрос.
    pub search_query: String,
    /// Индексы сообщений в активном буфере, совпадающих с запросом.
    pub search_matches: Vec<usize>,
    /// Текущая позиция в списке совпадений (индекс в `search_matches`).
    pub search_match_pos: Option<usize>,
    /// Поиск Ctrl+F: флаг отложенного пересчёта (debounce).
    pub search_pending: bool,
    /// Поиск Ctrl+F: момент последнего изменения запроса.
    pub search_last_edit: Option<Instant>,
    /// Структурированные результаты поиска по FTS5 (для рендера с подсветкой).
    /// Ключ — индекс search-буфера в `buffers.buffers`.
    pub search_result_items: HashMap<usize, Vec<crate::history::SearchResultItem>>,
    /// Режим копирования (выбор нескольких сообщений для копирования).
    pub copy_mode: bool,
    /// Индексы выбранных сообщений в активном буфере (для copy mode).
    pub copy_selection: HashSet<usize>,
}

impl App {
    pub fn new(
        jid: String,
        spell_checker: Option<SpellChecker>,
        ui: UiConfig,
        theme: Theme,
        ox_enabled: bool,
        history: Option<Arc<Mutex<History>>>,
    ) -> Self {
        let mut input = TextArea::default();
        input.set_placeholder_text("Type a message... (Shift+Enter for new line)");
        input.set_style(Style::default().fg(theme.input_text));
        // Дефолт `TextArea` подчёркивает всю строку курсора — с ним подсветка
        // опечатки не отличалась бы от обычного текста ни в одной теме.
        input.set_cursor_line_style(Style::default());
        let mut buffers = BufferManager::new();
        // Стартовое приветствие в Status-буфер
        buffers.push_message(0, format!("xmpp-tui v{}", env!("CARGO_PKG_VERSION")));
        buffers.push_message(0, format!("jid: {jid}"));
        buffers.push_message(0, String::new());
        // Лимит строк буфера из конфига (0 = дефолт 2000)
        let max_lines = if ui.max_buffer_lines == 0 { 2000 } else { ui.max_buffer_lines };
        buffers.set_max_lines(max_lines);
        // MAM-конфиг: читаем поля ui до move в Self
        let gap_fill_days = ui.history_gap_fill_days;
        let gap_fill_step_days = ui.history_gap_fill_step_days;
        Self {
            buffers,
            roster: HashMap::new(),
            input,
            connected: false,
            jid,
            current_target: None,
            roster_offset: 0,
            roster_visible_height: Cell::new(5),
            roster_selected: 0,
            focus: FocusTarget::Input,
            last_typed: Instant::now(),
            composing_sent: false,
            typing: Vec::new(),
            spell_checker,
            spell_highlights_for: None,
            ui,
            context_menu: ContextMenu::new(),
            focused: true,
            room_occupants: std::collections::HashMap::new(),
            theme,
            input_history: Vec::new(),
            history_pos: None,
            tab_state: None,
            jid_candidates: Vec::new(),
            contact_resources: std::collections::HashMap::new(),
            contact_moods: std::collections::HashMap::new(),
            own_mood: None,
            sm_active: false,
            sm_resumed: false,
            ox_active: ox_enabled,
            ox_fingerprint: None,
            ox_cached_keys: Vec::new(),
            ox_sig_status: std::collections::HashMap::new(),
            quit_requested: false,
            cmd_tx: None,
            mam_engine: MamEngine::new(MamConfig {
                page_size: 50,
                gap_fill_days,
                gap_fill_step_days,
                min_messages: 0,
                max_expand_rounds: 5,
            }),
            tofu_challenge: None,
            bookmarks: Vec::new(),
            mam_sync_pending: None,
            search_active: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_match_pos: None,
            search_pending: false,
            search_last_edit: None,
            search_result_items: HashMap::new(),
            copy_mode: false,
            copy_selection: HashSet::new(),
            history,
        }
    }

    /// Ширина ростера из `[ui] roster_width`. Ноль или пятьсот не оставляют колонок
    /// чату, поэтому граница зажимается.
    pub fn roster_width(&self) -> u16 {
        self.ui.roster_width.clamp(10, 60)
    }

    /// Видим ли таб-бар: одна строка, когда вкладок больше одной и он включён.
    /// Решение принимает [`screen_layout`], чтобы рендер и хит-тест мыши не
    /// разматывали условие заново каждое.
    pub fn tab_visible(&self) -> bool {
        self.ui.tab_bar.enabled && self.buffers.len() > 1
    }

    /// Высота поля ввода с учётом содержимого и настроек.
    pub fn input_height(&self, total_height: u16) -> u16 {
        let lines = self.input.lines().len();
        input_lines_to_height(lines, self.ui.input_expand_pct, total_height)
    }

    /// Отправить MAM-запрос и сохранить его параметры для RSM-продолжения.
    /// `handle_command` обработает и разошлёт команды в XMPP.
    fn send_commands(&self, commands: Vec<XmppCommand>) {
        if let Some(ref cmd_tx) = self.cmd_tx {
            for cmd in commands {
                let _ = cmd_tx.send(cmd);
            }
        }
    }

    // ── File Transfer (HTTP Upload / IBB) ─────────────────────────────

    /// Обработать событие файлообмена.
    fn handle_ft_event(&mut self, event: crate::xep_0363::FtEvent) {
        let status_idx = 0;
        match event {
            crate::xep_0363::FtEvent::UploadSlotFailed { id, error } => {
                self.buffers.push_message(status_idx,
                    format!("⚠ Upload slot request failed (id={id}): {error}"));
            }
            crate::xep_0363::FtEvent::UploadComplete { id, get_url, peer } => {
                self.buffers.push_message(status_idx,
                    format!("✓ Upload complete (id={id}): {get_url}"));

                // Если указан peer — отправляем ссылку через XEP-0066 Out-of-Band Data
                let jid = peer.clone().or_else(|| {
                    self.current_target.clone()
                        .and_then(|t| t.parse::<xmpp_parsers::jid::Jid>().ok())
                });

                if let (Some(ref cmd_tx), Some(to)) = (self.cmd_tx.as_ref(), jid) {
                    // По XEP-0363 §7, URL рекомендуется отправлять через
                    // Out-of-Band Data (XEP-0066): тело сообщения + OOB-элемент.
                    // Строим полную станцию через SendStanza.
                    let oob_xml = crate::xep_0363::build_oob_xml(&get_url);
                    let body = get_url.clone();
                    let target_jid = to.to_string();
                    let groupchat = {
                        let active = self.buffers.active();
                        active.kind == crate::buffer::BufferKind::Muc
                    };

                    // Собираем message с body + OOB payload
                    let mut msg = xmpp_parsers::message::Message::new(Some(to));
                    if groupchat {
                        msg.type_ = xmpp_parsers::message::MessageType::Groupchat;
                    }
                    msg.bodies.insert(
                        xmpp_parsers::message::Lang::default(),
                        body.clone(),
                    );
                    if let Ok(oob_el) = oob_xml.parse::<minidom::Element>() {
                        msg.payloads.push(oob_el);
                    }
                    let _ = cmd_tx.send(XmppCommand::SendStanza(msg.into()));

                    // Показываем в локальном чате
                    let echo = format!("📁 sent file: {get_url}");
                    let buf_idx = self.buffers.get_or_create_chat(&target_jid);
                    let ts = self.now_formatted();
                    self.buffers.push_message(buf_idx, format!("[{ts}] <me> {echo}"));
                }
            }
            crate::xep_0363::FtEvent::UploadFailed { id, error } => {
                self.buffers.push_message(status_idx,
                    format!("⚠ Upload failed (id={id}): {error}"));
            }
            crate::xep_0363::FtEvent::UploadServiceDiscovered { service, max_file_size } => {
                let size_msg = match max_file_size {
                    Some(s) => format!(", max file size: {} bytes ({} MiB)", s, s / 1_048_576),
                    None => String::new(),
                };
                self.buffers.push_message(status_idx,
                    format!("📁 Upload service: {service}{size_msg}"));
            }
            crate::xep_0363::FtEvent::UploadServiceDiscoveryFailed { error } => {
                self.buffers.push_message(status_idx,
                    format!("⚠ Upload service discovery failed: {error}"));
            }
            crate::xep_0363::FtEvent::IbbSessionOpened { sid, from, block_size } => {
                self.buffers.push_message(status_idx,
                    format!("📁 IBB session opened (sid={sid}) from {from}, block-size={block_size}"));
            }
            crate::xep_0363::FtEvent::IbbData { sid, seq, received, total } => {
                let total_str = total.map(|t| format!(" / {t}")).unwrap_or_default();
                self.buffers.push_message(status_idx,
                    format!("📁 IBB {sid}: chunk {seq} ({received}{total_str} bytes)"));
            }
            crate::xep_0363::FtEvent::IbbSessionClosed { sid, from, data } => {
                self.buffers.push_message(status_idx,
                    format!("📁 IBB session closed (sid={sid}) from {from}, {} bytes received", data.len()));
            }
            crate::xep_0363::FtEvent::IbbSessionFailed { sid, error } => {
                self.buffers.push_message(status_idx,
                    format!("⚠ IBB session failed (sid={sid}): {error}"));
            }
            crate::xep_0363::FtEvent::IbbSent { sid, peer } => {
                self.buffers.push_message(status_idx,
                    format!("✓ IBB transfer complete (sid={sid}) to {peer}"));
            }
            crate::xep_0363::FtEvent::UploadPutStarted { id } => {
                self.buffers.push_message(status_idx,
                    format!("📤 Uploading (id={id})…"));
            }
            crate::xep_0363::FtEvent::StatusReport { pending_slots, ibb_sessions, upload_service, max_file_size } => {
                let svc = upload_service.as_deref().unwrap_or("(none)");
                let max = match max_file_size {
                    Some(s) if s >= 1_048_576 => format!("{} MiB", s / 1_048_576),
                    Some(s) => format!("{s} bytes"),
                    None => "(unknown)".into(),
                };
                self.buffers.push_message(status_idx,
                    format!("📁 File Transfer status — service: {svc}, max: {max}"));
                self.buffers.push_message(status_idx,
                    format!("   Pending uploads: {pending_slots}"));
                if ibb_sessions.is_empty() {
                    self.buffers.push_message(status_idx,
                        "   IBB sessions: none".into());
                } else {
                    for sid in &ibb_sessions {
                        self.buffers.push_message(status_idx,
                            format!("   IBB session: {sid}"));
                    }
                }
            }
        }
    }

    // ── Поиск по буферу (Ctrl+F) ──────────────────────────────────────

    /// Выйти из режима поиска, сбросить состояние.
    fn exit_search(&mut self) {
        if self.search_active {
            self.search_active = false;
            self.search_query.clear();
            self.search_matches.clear();
            self.search_match_pos = None;
            self.search_pending = false;
            self.search_last_edit = None;
        }
    }

    /// Процитировать последнее сообщение в активном буфере: вставить
    /// `> @sender: body` в поле ввода.
    pub fn quote_last_message(&mut self) {
        let msgs = &self.buffers.active().messages;
        // Ищем последнее сообщение вида «[чч:мм] <sender> body»
        let last_chat = msgs.iter().rev().find(|line| {
            line.len() > 8
                && line.as_bytes().starts_with(b"[")
                && line.as_bytes()[6] == b']'
                && line.as_bytes()[7] == b' '
                && line.as_bytes().get(8) == Some(&b'<')
        });
        match last_chat {
            Some(line) => {
                // Снимаем метку времени: line_text даёт «<sender> body»
                let content = line_text(line);
                if let Some(rest) = content.strip_prefix('<') {
                    if let Some((sender, body)) = rest.split_once('>') {
                        let body = body.trim();
                        let quoted = if body.is_empty() {
                            format!("> @{sender}")
                        } else {
                            format!("> @{sender}: {body}")
                        };
                        self.input.insert_str(&quoted);
                        return;
                    }
                }
                // Не смогли разобрать — цитируем весь текст без метки
                self.input.insert_str(&format!("> {content}"));
            }
            None => {
                let status_idx = 0;
                self.buffers.push_message(status_idx,
                    "ℹ Nothing to quote — no messages in this buffer".into());
            }
        }
    }

    /// Перестроить список совпадений по `search_query` в активном буфере.
    fn rebuild_search_matches(&mut self) {
        self.search_matches.clear();
        self.search_match_pos = None;
        if self.search_query.is_empty() {
            return;
        }
        let q = self.search_query.to_lowercase();
        let msgs = &self.buffers.active().messages;
        for (i, msg) in msgs.iter().enumerate() {
            let matches = if self.search_query.is_ascii() && msg.is_ascii() {
                // ASCII fast path: без аллокаций, byte-level сравнение
                let q_bytes = self.search_query.as_bytes();
                msg.as_bytes().windows(q_bytes.len()).any(|w| w.eq_ignore_ascii_case(q_bytes))
                    || line_text(msg).as_bytes().windows(q_bytes.len()).any(|w| w.eq_ignore_ascii_case(q_bytes))
            } else {
                let text = msg.to_lowercase();
                text.contains(&q) || line_text(msg).to_lowercase().contains(&q)
            };
            if matches {
                self.search_matches.push(i);
            }
        }
        if !self.search_matches.is_empty() {
            self.search_match_pos = Some(0);
            self.scroll_to_match();
        }
    }

    /// Прокрутить буфер к текущему совпадению.
    fn scroll_to_match(&mut self) {
        let Some(pos) = self.search_match_pos else { return };
        let Some(&msg_idx) = self.search_matches.get(pos) else { return };
        self.buffers.active_mut().set_scroll(msg_idx + 1);
    }

    /// Перейти к следующему совпадению.
    fn search_next_match(&mut self) {
        if self.search_matches.is_empty() { return; }
        let pos = self.search_match_pos.map_or(0, |p| {
            if p + 1 < self.search_matches.len() { p + 1 } else { 0 }
        });
        self.search_match_pos = Some(pos);
        self.scroll_to_match();
    }

    /// Найти индекс элемента поискового результата на который «указывает»
    /// текущая позиция скролла (середина видимого окна).
    fn search_item_at_scroll(&self) -> Option<(String, i64)> {
        let active = self.buffers.active();
        let items = self.search_result_items.get(&self.buffers.active)?;

        // Вычисляем центральную строку видимого окна
        let total_visible = active.messages.len().min(active.scroll);
        let center = if total_visible > 0 {
            active.scroll.saturating_sub(total_visible / 2)
        } else {
            active.scroll
        };

        // Сканируем от центра вниз в поисках строки с результатом
        for abs in center..active.messages.len() {
            let msg = &active.messages[abs];
            if msg.starts_with("  →") || msg.starts_with("  ←") {
                // Извлекаем body (после ": ") и ищем item с таким body
                if let Some(body) = msg.split(": ").nth(1) {
                    for item in items {
                        if item.body == body {
                            return Some((item.jid_remote.clone(), item.timestamp));
                        }
                    }
                }
            }
        }
        // Сканируем от центра вверх
        for abs in (0..center).rev() {
            let msg = &active.messages[abs];
            if msg.starts_with("  →") || msg.starts_with("  ←") {
                if let Some(body) = msg.split(": ").nth(1) {
                    for item in items {
                        if item.body == body {
                            return Some((item.jid_remote.clone(), item.timestamp));
                        }
                    }
                }
            }
        }
        None
    }

    /// Прыгнуть в чат по результату поиска: активировать буфер контакта,
    /// прокрутить к найденному сообщению, переключить фокус на ввод.
    fn jump_to_search_result(&mut self, jid_remote: &str, timestamp: i64) {
        let buf_idx = self.buffers.get_or_create_chat(jid_remote);
        self.activate_buffer(buf_idx);

        // Пытаемся найти сообщение в буфере по timestamp
        if let Some(pos) = self.buffers.buffers[buf_idx].stamps.iter().rposition(|s| {
            *s == Some(timestamp)
        }) {
            self.buffers.buffers[buf_idx].set_scroll(pos + 1);
        }

        self.focus = FocusTarget::Input;
    }

    /// Перейти к предыдущему совпадению.
    fn search_prev_match(&mut self) {
        if self.search_matches.is_empty() { return; }
        let pos = self.search_match_pos.map_or(self.search_matches.len() - 1, |p| {
            if p > 0 { p - 1 } else { self.search_matches.len() - 1 }
        });
        self.search_match_pos = Some(pos);
        self.scroll_to_match();
    }

    // ── Copy mode ─────────────────────────────────────────────────────────

    /// Войти в режим копирования: сбросить выделение, установить флаг.
    pub fn enter_copy_mode(&mut self) {
        self.copy_mode = true;
        self.copy_selection.clear();
        self.focus = FocusTarget::Input; // курсор на чат
    }

    /// Выйти из режима копирования.
    pub fn exit_copy_mode(&mut self) {
        self.copy_mode = false;
        self.copy_selection.clear();
    }

    /// Переключить выделение текущего сообщения (под курсором-строкой).
    pub fn toggle_copy_selection(&mut self, msg_idx: usize) {
        if !self.copy_selection.remove(&msg_idx) {
            self.copy_selection.insert(msg_idx);
        }
    }

    /// Скопировать все выбранные сообщения в буфер обмена.
    /// `formatted` — если true, markdown-разметка удаляется (чистый текст);
    /// если false — копируется как есть.
    pub fn copy_selected(&self, formatted: bool) {
        let buf = self.buffers.active();
        let mut parts: Vec<&str> = self.copy_selection.iter()
            .filter_map(|&idx| buf.messages.get(idx).map(|s| s.as_str()))
            .collect();
        parts.sort_by_key(|s| {
            // Сортируем по положению в буфере (индексы уже отфильтрованы)
            buf.messages.iter().position(|m| m.as_str() == *s).unwrap_or(usize::MAX)
        });
        let text = parts.join("\n---\n");
        if text.is_empty() { return; }
        if formatted {
            copy_to_clipboard(&strip_markdown(&text));
        } else {
            copy_to_clipboard(&text);
        }
    }

    /// Активировать буфер и обновить current_target.
    pub fn activate_buffer(&mut self, idx: usize) {
        // При смене буфера сбрасываем поиск: совпадения относятся к старому.
        self.exit_search();
        let jid = self.buffers.buffers.get(idx).and_then(|b| b.jid.clone());
        self.buffers.activate(idx);
        self.current_target = self.buffers.active().jid.clone();
        // Подгружаем историю из SQLite. Всегда, а не только когда буфер пуст:
        // при race-условии MAM-сообщения от предыдущей сессии могут успеть
        // заполнить буфер ДО activate_buffer, и SQLite останется не загружен —
        // самые свежие сообщения (полученные live, ещё не в MAM) пропадут.
        if let Some(ref jid) = jid {
            self.load_history_for_buffer(jid, idx, 50);
        }
        // Всегда пытаемся загрузить свежие сообщения из MAM-архива,
        // если нет активной сессии и JID не исчерпан.
        // Это нужно в двух случаях:
        //   а) буфер пуст  — первая загрузка;
        //   б) буфер непуст — после рестарта в SQLite есть старые сообщения,
        //      но новые (из MAM) ещё не догружены.
        if let Some(ref jid) = jid {
            if let Ok(to) = jid.parse::<Jid>() {
                let jid_key = to.to_bare().to_string();
                if !self.mam_engine.has_session(&jid_key)
                    && !self.mam_engine.is_exhausted(&jid_key)
                {
                    let groupchat = self.buffers.buffers[idx].kind == BufferKind::Muc;
                    let result = self.mam_engine.handle_command(MamUserCmd::Latest {
                        jid: to, until: None, groupchat,
                    });
                    self.send_commands(result.commands);
                }
            }
        }
        // Автоподгрузка по временному диапазону, если настроено
        if self.ui.history_auto_load_minutes > 0 {
            if let Some(ref jid) = self.buffers.buffers.get(idx).and_then(|b| b.jid.clone()) {
                self.load_history_since(idx, &jid, self.ui.history_auto_load_minutes);
            }
        }
        // Forward-fill: догрузка пробела через MamEngine.
        if self.mam_engine.config().gap_fill_days > 0 {
            let (oldest, groupchat, jid_str) = {
                let buf = &self.buffers.buffers[idx];
                (buf.oldest_stamp, buf.kind == BufferKind::Muc, buf.jid.clone())
            };
            if let (Some(oldest), Some(ref jid)) = (oldest, jid_str) {
                let now = time::OffsetDateTime::now_utc().unix_timestamp();
                let threshold = (self.mam_engine.config().gap_fill_days as i64) * 86400;
                if now - oldest > threshold
                    && !self.mam_engine.has_session(jid)
                    && !self.mam_engine.is_exhausted(jid)
                {
                    if let Ok(to) = jid.parse::<Jid>() {
                        // FillGaps тянет сегменты от now до oldest. Чтобы
                        // gap_fill_days был лимитом, а не триггером, обрезаем
                        // нижнюю границу до now - gap_fill_days.
                        let fill_oldest = oldest.max(now - threshold);
                        let result = self.mam_engine.handle_command(MamUserCmd::FillGaps {
                            jid: to, oldest: fill_oldest, now, groupchat,
                        });
                        self.send_commands(result.commands);
                        for event in &result.events {
                            if let MamEvent::Progress { message, .. } | MamEvent::Complete { message, .. } = event {
                                active_chat_log_mut(self)
                                    .push(message.clone().into());
                            }
                        }
                    }
                }
            }
        }
    }

    /// Загрузить историю из SQLite в буфер, если он пуст (новая беседа).
    pub fn load_history_if_empty(&mut self, buf_idx: usize) {
        if self.buffers.buffers[buf_idx].messages.is_empty() {
            if let Some(ref jid) = self.buffers.buffers[buf_idx].jid.clone() {
                self.load_history_for_buffer(jid, buf_idx, 50);
            }
        }
    }

    /// Загрузить последние N сообщений из SQLite-истории в начало буфера (без offset).
    fn load_history_for_buffer(&mut self, jid: &str, buf_idx: usize, limit: usize) {
        let _ = self.load_history_at_offset(jid, buf_idx, limit, 0);
    }

    fn load_history_since(&mut self, buf_idx: usize, jid: &str, minutes: u64) {
        let history = match self.history {
            Some(ref h) => h,
            None => return,
        };
        let now_ts = time::OffsetDateTime::now_utc().unix_timestamp();
        let until = if self.buffers.buffers[buf_idx].messages.is_empty() {
            now_ts
        } else {
            history
                .lock()
                .ok()
                .and_then(|h| h.recent_with_offset(jid, 1, 0).ok())
                .and_then(|msgs| msgs.first().map(|m| m.timestamp))
                .unwrap_or(now_ts)
        };
        let since = until.saturating_sub((minutes * 60) as i64);
        let limit = 2000;
        let msgs = match history.lock() {
            Ok(h) => h.recent_since(jid, since, limit).unwrap_or_default(),
            Err(_) => return,
        };
        if msgs.is_empty() {
            return;
        }
        // Обновляем oldest_stamp
        if let Some(oldest) = msgs.last().map(|m| m.timestamp) {
            let buf = &mut self.buffers.buffers[buf_idx];
            if buf.oldest_stamp.is_none_or(|old| oldest < old) {
                buf.oldest_stamp = Some(oldest);
            }
        }
        // Собираем ключи уже показанных строк: (0, direction_jid, body).
        // Используем 0 как заглушку timestamp — для дедупа по from+body
        // (два сообщения с одинаковым from+body считаем одним, даже если
        // timestamps разные). Сами stamps в буфере есть, но парсить их из
        // форматированной строки — сложно, а 0-заглушка достаточна, чтобы
        // не вставлять заново весь набор, уже загруженный из SQLite шагом 1.
        let mut seen: std::collections::HashSet<(i64, String, String)> =
            std::collections::HashSet::new();
        for line in &self.buffers.buffers[buf_idx].messages {
            let line = line.trim_start();
            let line = line.strip_prefix(BACKFILL_MARK).unwrap_or(line);
            if let Some(rest) = line.strip_prefix('[') {
                if let Some(close) = rest.find(']') {
                    let after = &rest[close + 1..];
                    if let Some(from_end) = after.find('>') {
                        let from_part = &after[2..from_end];
                        let body_part = after[from_end + 2..].to_string();
                        seen.insert((0, from_part.to_string(), body_part));
                    }
                }
            }
        }

        let mut insert_at = 0usize;
        for msg in msgs.into_iter().rev() {
            let direction_key = match msg.direction {
                history::Direction::Incoming => msg.jid_remote.clone(),
                history::Direction::Outgoing => "me".to_string(),
            };
            // Key-формат должен совпадать с seen.insert выше: (0, direction, body)
            let key = (0i64, direction_key.clone(), msg.body.clone());
            if seen.contains(&key) {
                continue;
            }
            let direction = match msg.direction {
                history::Direction::Incoming => format!("<{}>", msg.jid_remote),
                history::Direction::Outgoing => "<me>".into(),
            };
            let ts = self.format_stamp(msg.timestamp);
            let line = format!("[{ts}] {direction} {}", msg.body);
            self.buffers.buffers[buf_idx].messages.insert(insert_at, line);
            self.buffers.buffers[buf_idx].stamps.insert(insert_at, Some(msg.timestamp));
            insert_at += 1;
        }
    }

    /// Загрузить N сообщений из SQLite-истории в начало буфера, пропуская offset последних.
    /// Возвращает количество загруженных строк (меньше limit = история кончилась).
    pub fn load_history_at_offset(
        &mut self, jid: &str, buf_idx: usize, limit: usize, offset: usize,
    ) -> (u64, Option<i64>) {
        let history = match self.history {
            Some(ref h) => h,
            None => return (0, None),
        };
        let msgs = match history.lock() {
            Ok(h) => h.recent_with_offset(jid, limit, offset).unwrap_or_default(),
            Err(_) => return (0, None),
        };
        let count = msgs.len() as u64;
        if msgs.is_empty() {
            return (count, None);
        }
        // Самое свежее из загруженного — первый в результате (новые-first).
        let newest_loaded = msgs.first().map(|m| m.timestamp);
        // Обновляем oldest_stamp по самому старому загруженному сообщению.
        if let Some(oldest_loaded) = msgs.last().map(|m| m.timestamp) {
            let buf = &mut self.buffers.buffers[buf_idx];
            if buf.oldest_stamp.is_none_or(|old| oldest_loaded < old) {
                buf.oldest_stamp = Some(oldest_loaded);
            }
        }
        // Строим seen-множество по (direction_bare, body) — чтобы не вставлять
        // сообщения, уже показанные в буфере (дубли после MAM-race).
        // Нормализуем sender до bare JID, чтобы MAM-строка с ресурсом
        // совпала с SQLite-строкой без ресурса.
        // Формат строки: [ts] 🕰️? <sender> body. <sender> может быть
        // после эмодзи, поэтому ищем '<' динамически, а не через [2..].
        let mut seen: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        for line in &self.buffers.buffers[buf_idx].messages {
            let line = line.trim_start();
            let line = line.strip_prefix(BACKFILL_MARK).unwrap_or(line);
            if let Some(rest) = line.strip_prefix('[') {
                if let Some(close) = rest.find(']') {
                    let after_bracket = &rest[close + 1..];
                    // Ищем позицию '<' — через неё определяем sender.
                    if let Some(open_angle) = after_bracket.find('<') {
                        if let Some(close_angle) = after_bracket.find('>') {
                            if close_angle > open_angle {
                                let from_with_resource = &after_bracket[open_angle + 1..close_angle];
                                let bare = bare_key(from_with_resource);
                                let body_part = after_bracket[close_angle + 2..].to_string();
                                seen.insert((bare, body_part));
                            }
                        }
                    }
                }
            }
        }
        // История отдана от свежих к старым; в буфер кладём от старых к свежим.
        let mut insert_at = 0usize;
        for msg in msgs.into_iter().rev() {
            // direction_key нормализуем до bare JID (как в seen).
            let direction_key = match msg.direction {
                history::Direction::Incoming => bare_key(&msg.jid_remote),
                history::Direction::Outgoing => "me".to_string(),
            };
            if seen.contains(&(direction_key, msg.body.clone())) {
                continue;
            }
            let direction = match msg.direction {
                history::Direction::Incoming => format!("<{}>", msg.jid_remote),
                history::Direction::Outgoing => "<me>".into(),
            };
            let ts = self.format_stamp(msg.timestamp);
            let line = format!("[{ts}] {direction} {}", msg.body);
            self.buffers.buffers[buf_idx].messages.insert(insert_at, line);
            self.buffers.buffers[buf_idx].stamps.insert(insert_at, Some(msg.timestamp));
            insert_at += 1;
        }
        (count, newest_loaded)
    }

    /// Автоматически подгрузить ещё истории, если скролл достиг верха буфера.
    /// Вызывается после PageUp / ScrollUp в чате. Использует `self.cmd_tx`
    /// для отправки MAM-запроса при исчерпании локальной истории.
    pub fn try_auto_load_more(&mut self, chat_height: Option<usize>) {
        let (scroll, msg_len, jid, kind) = {
            let buf = &self.buffers.buffers[self.buffers.active];
            (buf.scroll, buf.messages.len(), buf.jid.clone(), buf.kind)
        };
        // Срабатывает, когда scroll у верхней границы.
        // scroll_chat ограничивает scroll = max(0, msg_len - height).
        // Если сообщений меньше высоты чата, scroll всегда 0 и пользователь
        // не может докрутить до msg_len-1 — в этом случае считаем, что он
        // уже наверху.
        let max_scroll = match chat_height {
            Some(h) => msg_len.saturating_sub(h),
            None => msg_len.saturating_sub(1),
        };
        if scroll + 3 < max_scroll {
            return; // не на самом верху
        }
        let Some(ref jid) = jid else { return };
        let buf_idx = self.buffers.active;
        let pre_load_oldest = self.buffers.buffers[buf_idx].oldest_stamp;
        let limit = 50;
        let (count, newest_loaded) = self.load_history_at_offset(jid, buf_idx, limit, msg_len);

        // Gap detection: если между newest_loaded (самое свежее из загруженного)
        // и pre_load_oldest (самое старое из уже бывшего в буфере) есть пробел
        // больше gap_fill_days — заполняем его MAM-запросом.
        if count > 0 {
            if let (Some(newest), Some(oldest)) = (newest_loaded, pre_load_oldest) {
                let gap = oldest - newest;
                if gap > (self.mam_engine.config().gap_fill_days.max(1) as i64) * 86400 {
                    // Guard: не слать MAM, пока активна сессия для этого JID
                    // или архив исчерпан (сервер подтвердил, что больше нет).
                    if self.mam_engine.has_session(jid) || self.mam_engine.is_exhausted(jid) {
                        return;
                    }
                    tracing::debug!(
                        "AUTO_LOAD_MORE GAP: buf={buf_idx} gap={gap}s newest_loaded={newest} pre_load_oldest={oldest}",
                    );
                    if self.cmd_tx.is_some() {
                        if let Ok(to) = jid.parse::<Jid>() {
                            let groupchat = kind == BufferKind::Muc;
                            let result = self.mam_engine.handle_command(MamUserCmd::Expand {
                                jid: to, newest, oldest, groupchat,
                            });
                            self.send_commands(result.commands);
                        }
                    }
                    return; // MAM в полёте — выходим, не лезем в exhausted-ветку
                }
            }
        }

        if count < limit as u64 {
            // Локальная история кончилась — пробуем MAM.
            // Guard: не слать MAM, пока активна сессия для этого JID.
            if self.mam_engine.has_session(jid) {
                return;
            }
            let oldest_stamp = self.buffers.buffers[buf_idx].oldest_stamp;
            tracing::debug!(
                "AUTO_LOAD_MORE: msg_len={} local_loaded={} oldest_stamp={:?}",
                msg_len, count, oldest_stamp,
            );
            if self.cmd_tx.is_some() {
                if let Ok(to) = jid.parse::<Jid>() {
                    let groupchat = kind == BufferKind::Muc;
                    let result = match oldest_stamp {
                        Some(os) => {
                            let window_size = (self.mam_engine.config().gap_fill_days.max(1) as i64) * 86400;
                            let from = os.saturating_sub(window_size);
                            self.mam_engine.handle_command(MamUserCmd::Expand {
                                jid: to, newest: from, oldest: os, groupchat,
                            })
                        },
                        None => self.mam_engine.handle_command(MamUserCmd::Older {
                            jid: to, from: 0, groupchat,
                        }),
                    };
                    self.send_commands(result.commands);
                }
            }
        }
    }

    /// Буфер с результатами поиска по `query`; создаётся, если его ещё нет —
    /// запрос мог прийти не из TUI (`/search` через управляющий сокет).
    /// Адрес буфера (`search:<query>`) и есть связь «запрос → ответ», поэтому
    /// отдельная таблица соответствий была бы лишней.
    ///
    /// Сюда же входит и правило «в буфере только последний ответ»: зовут его
    /// обе двери — и ветка `/search`, и обработчик результата, — так что
    /// очистка обязана жить здесь, а не в одной из веток.
    pub fn search_buffer_for(&mut self, query: &str) -> usize {
        let idx = self.buffers.get_or_create_chat(&format!("search:{query}"));
        let buf = &mut self.buffers.buffers[idx];
        buf.kind = crate::buffer::BufferKind::Search;
        buf.title = format!("Search: {query}");
        buf.clear_lines();
        idx
    }

    /// Найти или создать буфер букмарков, очистить его и наполнить из
    /// `self.bookmarks`. Используется при `/bookmarks` и при обновлении
    /// букмарков с сервера.
    fn populate_bookmarks_buffer(&mut self) -> usize {
        let idx = self.buffers.get_or_create_chat("bookmarks:main");
        let buf = &mut self.buffers.buffers[idx];
        buf.kind = crate::buffer::BufferKind::Bookmarks;
        buf.title = "Bookmarks".into();
        buf.clear_lines();
        if self.bookmarks.is_empty() {
            buf.push("📑 No bookmarks stored on server.".into());
        } else {
            buf.push(format!("📑 {} bookmark(s):", self.bookmarks.len()));
            buf.push(String::new());
            for (i, bm) in self.bookmarks.iter().enumerate() {
                let room = bm.room.to_string();
                let name = bm.name.as_deref().unwrap_or("");
                let auto = if bm.autojoin { " [autojoin]" } else { "" };
                let nick = bm.nick.as_deref().map(|n| format!(" nick={n}")).unwrap_or_default();
                let pw = bm.password.as_ref().map(|_| " [password set]").unwrap_or_default();
                let line = if name.is_empty() {
                    format!("{}. {}{}{}{}", i + 1, room, auto, nick, pw)
                } else {
                    format!("{}. {} ({}){}{}{}", i + 1, name, room, auto, nick, pw)
                };
                buf.push(line);
            }
        }
        idx
    }

    /// Перейти к предыдущему сообщению в истории.
    pub fn history_previous(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let pos = match self.history_pos {
            Some(p) if p > 0 => p - 1,
            None => self.input_history.len() - 1,
            _ => return,
        };
        self.history_pos = Some(pos);
        let text = self.input_history[pos].clone();
        // Строка меняется целиком — цикл Tab-дополнения относится к прежней.
        self.tab_state = None;
        self.input.clear();
        self.input.insert_str(&text);
    }

    /// Перейти к следующему сообщению в истории.
    pub fn history_next(&mut self) {
        match self.history_pos {
            Some(p) if p + 1 < self.input_history.len() => {
                let pos = p + 1;
                self.history_pos = Some(pos);
                let text = self.input_history[pos].clone();
                self.tab_state = None;
                self.input.clear();
                self.input.insert_str(&text);
            }
            Some(_) => {
                // В конце истории — показываем пустой ввод
                self.history_pos = None;
                self.tab_state = None;
                self.input.clear();
            }
            None => {}
        }
    }

    /// Форматировать Unix timestamp с учётом настроек UI (show_dates, date_format).
    pub fn format_stamp(&self, ts: i64) -> String {
        format_ts_config(ts, self.ui.show_dates, &self.ui.date_format)
    }

    /// Текущее время, отформатированное с учётом настроек UI.
    pub fn now_formatted(&self) -> String {
        let ts = time::OffsetDateTime::now_utc().unix_timestamp();
        self.format_stamp(ts)
    }

    /// Добавить сообщение в историю (без дубликатов, макс. 50).
    pub fn push_history(&mut self, text: &str) {
        let text = text.to_string();
        // Не дублировать последнюю запись
        if self.input_history.last() == Some(&text) {
            return;
        }
        self.input_history.push(text);
        if self.input_history.len() > 50 {
            self.input_history.remove(0);
        }
        self.history_pos = None;
    }

    /// Обновить список JID-кандидатов для автодополнения.
    fn update_jid_candidates(&mut self) {
        let mut candidates: Vec<String> = Vec::new();
        // Из ростера
        for entry in self.roster.values() {
            if !candidates.contains(&entry.jid) {
                candidates.push(entry.jid.clone());
            }
        }
        // Из буферов чата/MUC (исключая специальные)
        for buf in self.buffers.buffers.iter() {
            if buf.kind == crate::buffer::BufferKind::Search { continue; }
            if buf.kind == crate::buffer::BufferKind::Status { continue; }
            if buf.kind == crate::buffer::BufferKind::Debug { continue; }
            if buf.kind == crate::buffer::BufferKind::Bookmarks { continue; }
            if let Some(jid) = &buf.jid {
                if !candidates.contains(jid) {
                    candidates.push(jid.clone());
                }
            }
        }
        self.jid_candidates = candidates;
    }

    /// Обработать Tab (циклическое дополнение).
    pub fn handle_tab(&mut self, shift: bool) {
        let line = self.input.lines().join("\n");
        if line.is_empty() && self.tab_state.is_none() {
            return;
        }

        let (row, col) = self.input.cursor();
        // `cursor()` считает символы внутри своей строки, а `line` — весь буфер,
        // склеенный переводом строк: каждая предыдущая строка стоит своих
        // символов плюс сам перевод. Без этого смещения Tab на второй строке
        // дополнял слово из первой.
        let col = self.input.lines().iter().take(row)
            .map(|l| l.chars().count() + 1)
            .sum::<usize>()
            + col;

        // Если уже циклируем — берём prefix/suffix до мутации
        if let Some(state) = &mut self.tab_state {
            let prefix = state.prefix.clone();
            let suffix = state.suffix.clone();
            let next = if shift {
                completion::cycle_shift_tab(state)
            } else {
                completion::cycle_tab(state)
            };
            if let Some(candidate) = next {
                let final_line = format!("{prefix}{candidate}{suffix}");
                let head = format!("{prefix}{candidate}");
                self.input.clear();
                self.input.insert_str(&final_line);
                self.place_cursor_after(&head);
            }
            return;
        }

        // Первый Tab — ищем слово и кандидатов
        let bounds = completion::word_bounds(&line, col);
        let word = &line[bounds.0..bounds.1];
        let prefix = line[..bounds.0].to_string();

        self.update_jid_candidates();
        let candidates = completion::find_candidates(word, &self.jid_candidates, Some(&prefix));

        if let Some(cands) = candidates {
            if cands.is_empty() { return; }
            let candidate = cands[0].clone();
            let n = cands.len();
            self.tab_state = Some(TabState {
                candidates: cands,
                // «Первый уже применили»: индекс должен ссылаться на
                // существующий элемент, поэтому при единственном кандидате это
                // 0, а не 1 (иначе второй Tab читал candidates[1] при len == 1).
                current: 1 % n,
                prefix: prefix.clone(),
                suffix: line[bounds.1..].to_string(),
            });
            let final_line = completion::apply_completion(&line, bounds, &candidate);
            let head = format!("{prefix}{candidate}");
            self.input.clear();
            self.input.insert_str(&final_line);
            self.place_cursor_after(&head);
        }
    }

    /// Поставить курсор на конец подставленного кандидата.
    ///
    /// `clear()` + `insert_str()` иначе всегда оставляют каретку в конце
    /// строки: Tab в середине фразы перекидывал её через хвост, и следующие
    /// символы вписывались в конец. `Jump` считает в символах — как и всё
    /// вокруг, включая [`completion::cursor_after`].
    fn place_cursor_after(&mut self, head: &str) {
        let (row, col) = completion::cursor_after(head);
        self.input.move_cursor(CursorMove::Jump(
            u16::try_from(row).unwrap_or(u16::MAX),
            u16::try_from(col).unwrap_or(u16::MAX),
        ));
    }

    /// Состояние контакта по совокупности его живых ресурсов.
    ///
    /// Строку ростера рисует самое настойчивое из состояний живых ресурсов
    /// (см. порядок [`RosterPresence`]): ушёл телефон — на строке остаётся
    /// то, что сказал десктоп, а не `Offline`, как было раньше (уход любого
    /// девайса ронял контакт в офлайн до следующего стэнза). Голый
    /// `unavailable` — «недоступен весь контакт» (RFC 6121 §4.4), снимает
    /// ресурсы разом. `Dnd` одного девайса перекрывает `Online` другого, а
    /// когда этот девайс уходит — строка возвращается к оставшимся, а не
    /// гаснет.
    fn presence_of(
        &mut self,
        bare: &str,
        resource: &str,
        station: RosterPresence,
        offline: bool,
    ) -> RosterPresence {
        let live = self.contact_resources.entry(bare.to_string()).or_default();
        if resource.is_empty() {
            live.clear();
        } else {
            live.retain(|(r, _)| r != resource);
        }
        if !offline {
            live.push((resource.to_string(), station));
        }
        live.iter().map(|(_, p)| *p).max().unwrap_or(RosterPresence::Offline)
    }

    pub fn handle_xmpp_event(&mut self, event: XmppEvent) {
        let status_idx = 0; // Status buffer is always first
        match event {
            XmppEvent::Connected { jid } => {
                self.connected = true;
                self.tofu_challenge = None; // TOFU resolved
                self.buffers.push_message(status_idx, format!("✓ Connected as {jid}"));
            }
            XmppEvent::Disconnected(reason) => {
                self.connected = false;
                self.tofu_challenge = None; // TOFU cancelled
                self.buffers.push_message(status_idx, format!("✗ {reason}"));
            }
            XmppEvent::Message(msg, from, stamp) => {
                // Станция без `<body/>` — не реплика. Отказ на отправленное
                // сообщение (RFC 6120 §8.6, `type='error'`) приходит именно
                // такой станцией, а `unwrap_or("")` читал отсутствие тела как
                // пустое: в буфер уходила строка `[21:03] <alice@example.org> `,
                // а `get_or_create_chat` заводил вкладку разговора, в котором
                // собеседник не сказал ничего. Пустое `<body></body>` — другое
                // дело: тело у станции есть, просто оно пустое.
                let Some(body) = msg.bodies.get("") else {
                    tracing::debug!("Сообщение от {from} без <body/> — показываем нечего");
                    return;
                };
                let body = body.as_str();
                if body.is_empty() {
                    tracing::debug!("Сообщение от {from} с пустым телом — показываем нечего");
                    return;
                }
                let ts = stamp
                    .map(|s| self.format_stamp(s))
                    .unwrap_or_else(|| self.now_formatted());
                let prefix = if stamp.is_some() { BACKFILL_MARK } else { "" };
                // OX-статус сообщения: 🔑 для подписанных, ⚠ для невалидных
                let bare_from = crate::xmpp::bare_key(&from.to_string());
                let ox_prefix = if self.ox_active {
                    match self.ox_sig_status.get(&bare_from) {
                        Some(true) => "🔑 ",
                        Some(false) => "⚠ ",
                        None => "",
                    }
                } else {
                    ""
                };
                let line = format!("[{ts}] {prefix}{ox_prefix}<{from}> {body}");

                // Буфер — по ключу разговора: голый JID контакта (иначе каждый
                // ресурс — `.../телефон`, `.../десктоп` — заводил бы вкладку),
                // но полный JID участника комнаты: личное (§8.3). Историю это
                // не разъезжает: `store_message` нормализует ключ сам.
                let key = conversation_key(&self.buffers, &from);
                let buf_idx = self.buffers.get_or_create_chat(&key);
                self.load_history_if_empty(buf_idx);
                // Архивные (MAM/carbon) — по метке, живые — в конец.
                // Forward-fill сообщения тоже вставляем по метке: find_insert_pos
                // сохраняет хронологию, специальный prepend не нужен.
                if let Some(ts_i) = stamp {
                    // Дедуп: проверяем, нет ли уже в буфере сообщения
                    // от того же отправителя с тем же телом (MAM vs SQLite).
                    {
                        let buf = &self.buffers.buffers[buf_idx];
                        if buf.messages.iter().any(|m| {
                            line_to_message_key(m).map_or(false, |(b, bod)| b == bare_from && bod == body)
                        }) {
                            tracing::debug!("MAM dedup: пропускаем «{body}» от {bare_from}");
                            return;
                        }
                    }
                    // Отмечаем получение сообщения для forward-fill (если активно)
                    self.mam_engine.note_message_arrived(&key);
                    // MAM/carbon: вставляем по метке, сохраняя хронологию.
                    // Обновляем oldest_stamp до вставки — find_insert_pos
                    // опирается на stamps соседних сообщений, а oldest_stamp
                    // нужен для пагинации (не влияет на позицию).
                    {
                        let buf = &mut self.buffers.buffers[buf_idx];
                        if buf.oldest_stamp.is_none_or(|old| ts_i < old) {
                            buf.oldest_stamp = Some(ts_i);
                        }
                    }
                    let pos = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.find_insert_pos(ts_i)
                    };
                    let buf = &mut self.buffers.buffers[buf_idx];
                    buf.insert_at(pos, line, Some(ts_i));
                    // Сервер прислал архив — снимаем флаг исчерпания.
                    self.mam_engine.clear_exhausted(&key);
                } else {
                    // Живое сообщение: push в конец.
                    self.buffers.push_message(buf_idx, line);
                    // Снимаем exhausted: появилось новое живое сообщение,
                    // при следующей активации проверим MAM.
                    self.mam_engine.clear_exhausted(&key);
                }
                // --- diagnostic MAM stamp (только лог) ---
                if stamp.is_some() {
                    tracing::info!("MAM msg: key='{key}' buf={buf_idx} from='{from}' body='{body}' stamp={stamp:?}");
                }

                // OSC 777 нотификация, если терминал не в фокусе
                // и сообщение живое (не MAM/Carbon-архив).
                if !self.focused && stamp.is_none() && !body.is_empty() {
                    let from_str = from.to_string();
                    let nick = from.node()
                        .map(|n| n.as_ref())
                        .unwrap_or(&from_str);
                    notify_osc777(nick, body);
                }
            }
            XmppEvent::OwnMessage { peer, body, stamp } => {
                tracing::debug!(
                    "OwnMessage: peer={peer} stamp={stamp:?} body_len={} key={}",
                    body.len(),
                    conversation_key(&self.buffers, &peer),
                );
                // Собственное сообщение прилетело второй дорогой (carbon
                // `<sent/>` или выгрузка из MAM). Локально оно уже набрано, но
                // в окно доставки могло не попасть — кладём в тот же буфер.
                let ts = stamp
                    .map(|s| self.format_stamp(s))
                    .unwrap_or_else(|| self.now_formatted());
                if body.is_empty() {
                    tracing::debug!("Carbon/MAM с пустым телом — показываем нечего");
                    return;
                }
                let prefix = if stamp.is_some() { BACKFILL_MARK } else { "" };
                // Собственные сообщения всегда подписаны, если OX активен
                let ox_prefix = if self.ox_active { "🔑 " } else { "" };
                let line = format!("[{ts}] {prefix}{ox_prefix}<me> {body}");
                let key = conversation_key(&self.buffers, &peer);
                let buf_idx = self.buffers.get_or_create_chat(&key);
                let pre_len = self.buffers.buffers[buf_idx].messages.len();
                // Forward-fill сообщения тоже вставляем по метке — find_insert_pos
                // сохраняет хронологию.
                if let Some(ts_i) = stamp {
                    // Дедуп carbon/MAM: если такое же тело от <me> уже есть — пропускаем.
                    {
                        let buf = &self.buffers.buffers[buf_idx];
                        if buf.messages.iter().any(|m| {
                            line_to_message_key(m).map_or(false, |(b, bod)| b == "me" && bod == body)
                        }) {
                            tracing::debug!("OwnMessage dedup: пропускаем «{body}»");
                            return;
                        }
                    }
                    // Отмечаем получение сообщения для forward-fill (если активно)
                    self.mam_engine.note_message_arrived(&key);
                    // MAM/carbon: вставляем по метке, сохраняя хронологию.
                    // Carbon пришёл сейчас (а не в момент stamp), но
                    // хронологический порядок важнее — иначе MAM-сообщения
                    // после загрузки SQLite оказываются после свежих строк.
                    let pos = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.find_insert_pos(ts_i)
                    };
                    let buf = &mut self.buffers.buffers[buf_idx];
                    buf.insert_at(pos, line, Some(ts_i));
                    self.mam_engine.clear_exhausted(&key);
                } else {
                    // Живое сообщение: push в конец.
                    self.buffers.push_message(buf_idx, line);
                    // Снимаем exhausted: появилось новое живое сообщение,
                    // при следующей активации проверим MAM.
                    self.mam_engine.clear_exhausted(&key);
                }
                let post_len = self.buffers.buffers[buf_idx].messages.len();
                tracing::debug!(
                    "OwnMessage: buf={buf_idx} pre_len={pre_len} -> post_len={post_len} scroll={} active={}",
                    self.buffers.buffers[buf_idx].scroll,
                    self.buffers.active,
                );
                // Обновляем oldest_stamp и mam_exhausted (если есть stamp).
                if let Some(ts_i) = stamp {
                    let buf = &mut self.buffers.buffers[buf_idx];
                    if buf.oldest_stamp.is_none_or(|old| ts_i < old) {
                        buf.oldest_stamp = Some(ts_i);
                    }
                    self.mam_engine.clear_exhausted(&key);
                }
                // Нотификация не нужна: это собственная реплика.
            }
            XmppEvent::Presence(pres, from) => {
                // О доступности говорят только `available` (без `@type`) и
                // `unavailable`, плюс отписка по подписке — она значит «больше
                // Presence не придёт». `error` — отказ на нашу станцию, и RFC
                // 6121 §4.4.2 прямо велит доступность не менять; `probe`,
                // `subscribe`, `subscribed` — служебный обмен подпиской. Раньше
                // все четверо попадали в ветку «онлайн»: отказ конфликта ников
                // рисовал в ростере живую комнату, а `subscribe` возвращал из
                // мёртвых контакт, ушедший час назад.
                if !matches!(
                    pres.type_,
                    xmpp_parsers::presence::Type::None
                        | xmpp_parsers::presence::Type::Unavailable
                        | xmpp_parsers::presence::Type::Unsubscribed
                        | xmpp_parsers::presence::Type::Unsubscribe
                ) {
                    let ts = self.now_formatted();
                    let line = if pres.type_ == xmpp_parsers::presence::Type::Error {
                        format!(
                            "[{ts}] ⚠ {from} refused our presence — {}",
                            presence_error_text(&pres)
                        )
                    } else {
                        format!("[{ts}] {from} sent presence `{}`", presence_type_name(&pres.type_))
                    };
                    self.buffers.push_message(status_idx, line);
                    return;
                }
                // `type="unavailable"` (и отписка по подписке) — контакт ушёл;
                // `show` в такой станзе не при чём.
                let offline = matches!(
                    pres.type_,
                    xmpp_parsers::presence::Type::Unavailable
                        | xmpp_parsers::presence::Type::Unsubscribed
                        | xmpp_parsers::presence::Type::Unsubscribe
                );
                let show_str = if offline {
                    "unavailable".into()
                } else {
                    match pres.show {
                        Some(ref s) => format!("{s:?}"),
                        None => "available".into(),
                    }
                };
                // Без узла в JID остаётся только домен — иначе все сервера сворачиваются в «?».
                let nick = from.node()
                    .map(|n| n.as_ref().to_string())
                    .unwrap_or_else(|| from.domain().to_string());
                let presence = if offline {
                    RosterPresence::Offline
                } else {
                    match pres.show {
                        Some(xmpp_parsers::presence::Show::Away) => RosterPresence::Away,
                        Some(xmpp_parsers::presence::Show::Dnd) => RosterPresence::Dnd,
                        Some(xmpp_parsers::presence::Show::Xa) => RosterPresence::Xa,
                        _ => RosterPresence::Online,
                    }
                };
                // Ростер ключуется по голому JID: presence приходит с ресурсом
                // (`contact@example.org/телефон`), и по полному JID на каждый
                // девайс контакта заводилась бы своя строка ростера. В лог
                // строка уходит полным JID — там ресурс как раз интересен.
                let bare = from.to_bare().to_string();
                let resource = from.resource().map_or("", |r| r.as_str());
                let presence = self.presence_of(&bare, resource, presence, offline);
                tracing::debug!(
                    "presence: bare={bare}, resource={resource}, type={:?}, show={:?}, \
                     offline={offline}, aggregated={presence:?}, roster_len={}",
                    pres.type_, pres.show,
                    self.roster.len(),
                );
                // Настроение приехало внутри presence (XEP-0107), а `unavailable`
                // закрывает доступность — и всё, что в ней висело. `contact_moods`
                // пополнялся и никогда не пустел, поэтому `🎭happy` стояло в
                // ростере рядом с серым значком ушедшего контакта до следующего
                // настроения, которого могло не случиться. Отпускает по
                // агрегату: живой девайс держит настроение, даже если телефон,
                // приславший его, уже отвалился.
                if presence == RosterPresence::Offline {
                    self.contact_moods.remove(&bare);
                }
                // Определяем отображаемое имя: roster_name > JID node
                let nbare = roster_key(&bare);
                // Логируем ключи для отладки — удалить после фикса
                tracing::debug!("presence: bare='{bare}' nbare='{nbare}' existing={} roster_keys={:?}",
                    self.roster.contains_key(&nbare),
                    self.roster.keys().map(|k| k.as_str()).collect::<Vec<&str>>());
                let display_name = {
                    let existing = self.roster.get(&nbare);
                    match existing.and_then(|e| e.roster_name.as_ref()) {
                        Some(name) => name.clone(),
                        None => nick.clone(),
                    }
                };
                let entry = RosterEntry {
                    display: format!("{}{}", presence_icon(presence), display_name),
                    jid: nbare.clone(),
                    presence,
                    groups: Vec::new(),
                    roster_name: None, // будет обновлено при Roster IQ
                };

                // Обновить существующую запись или добавить новую
                if let Some(existing) = self.roster.get_mut(&nbare) {
                    tracing::debug!("presence FOUND nbare='{nbare}': old presence={:?} display='{}'",
                        existing.presence, existing.display);
                    existing.display = entry.display;
                    existing.presence = entry.presence;
                    tracing::debug!("presence UPDATE nbare='{nbare}': new presence={:?} display='{}'",
                        existing.presence, existing.display);
                    // roster_name, groups не затираем — они приходят из Roster IQ
                } else {
                    tracing::debug!("presence NOT FOUND nbare='{nbare}' — вставляем новую запись");
                    self.roster.insert(nbare.clone(), entry);
                }

                let ts = self.now_formatted();
                self.buffers.push_message(status_idx, format!("[{ts}] {from} is {show_str}"));
            }
            XmppEvent::Error(err) => {
                self.buffers.push_message(status_idx, format!("⚠ {err}"));
            }
            XmppEvent::TofuChallenge { host, fingerprint } => {
                self.tofu_challenge = Some((host.clone(), fingerprint.clone()));
                self.buffers.push_message(status_idx, format!(
                    "┌─ ◒ TOFU: New TLS certificate for {host}"
                ));
                self.buffers.push_message(status_idx, format!(
                    "│ Fingerprint: {fingerprint}"
                ));
                self.buffers.push_message(status_idx, format!(
                    "└─ Press [y] to accept, [n] to reject, [Esc] to skip"
                ));
            }
            XmppEvent::Iq(_) => {
                tracing::debug!("IQ event received (handled by xmpp core)");
            }
            XmppEvent::RoomMessage { room, nick, body } => {
                let ts = self.now_formatted();
                if body.is_empty() {
                    tracing::debug!("Комнатное сообщение с пустым телом — показываем нечего");
                    return;
                }
                let line = format!("[{ts}] [{room}] <{nick}> {body}");
                // groupchat-сообщение бывает только из комнаты: буфер обязан
                // быть Muc, иначе `/occupants` не узнает её от 1-на-1 чата.
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);
                self.buffers.push_message(buf_idx, line);

                // OSC 777 нотификация, если терминал не в фокусе
                if !self.focused && !body.is_empty() {
                    notify_osc777(&format!("[{room}]"), &body);
                }
            }
            XmppEvent::RoomTopic { room, nick, topic } => {
                // Тема — не реплика, а событие комнаты: в лог она идёт строкой
                // `***`, как входы и выходы. Заголовок буфера не трогаем: его
                // режет tab bar, и тема в нем только мешает.
                let ts = self.now_formatted();
                let line = format!("[{ts}] [{room}] *** {nick} changed the topic to: {topic}");
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);
                self.buffers.push_message(buf_idx, line);
            }
            XmppEvent::RoomPresence { room, nick, available, jid, affiliation, role } => {
                let ts = self.now_formatted();
                let status = if available { "joined" } else { "left" };
                let line = format!("[{ts}] [{room}] {nick} {status}");
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);
                self.buffers.push_message(buf_idx, line);

                // Трекинг occupant count и списка участников
                let occupants = self.room_occupants.entry(room.clone()).or_default();
                if available {
                    match occupants.iter_mut().find(|o| o.nick == nick) {
                        // Повторное presence'е того же ника (смена show,
                        // выдача голоса): обновляем карточку, а не заводим дубль.
                        Some(o) => {
                            if jid.is_some() { o.jid = jid; }
                            if affiliation.is_some() { o.affiliation = affiliation; }
                            if role.is_some() { o.role = role; }
                        }
                        None => occupants.push(Occupant {
                            nick: nick.clone(),
                            jid,
                            affiliation,
                            role,
                        }),
                    }
                } else {
                    occupants.retain(|o| o.nick != nick);
                }
                // Обновляем заголовок буфера с occupant count
                let current = occupants.len();
                let title = self.buffers.buffers[buf_idx].title.split(" [" ).next().unwrap_or(&self.buffers.buffers[buf_idx].title).to_string();
                self.buffers.buffers[buf_idx].title = format!("{} [{}]", title, current);
            }
            XmppEvent::ChatState { from, state } => {
                // В 1-на-1 ресурс — чужое устройство, а разговор один, поэтому
                // отметка принадлежит голому JID: `composing` приезжает с
                // `alice@example.org/телефон`, а человек смотрит в буфер
                // `alice@example.org`. В комнате ресурс — ник участника, и тот
                // же срез превращает весь состав в одно лицо: `paused` одного
                // гасит чужую печать, `composing` одного зажигает знак на весь
                // разговор. Ключ выбирается по типу беседы — тем же предикатом,
                // что и `type` у уходящей станции.
                let bare = from.to_bare();
                let room = conversation_is_a_room(self, &bare);
                // XEP-0085 §5.5 п.3: `<gone/>` от другого участника
                // игнорируется. Он значит «покинул комнату», а не «закрыл чат
                // со мной», и таких станций в комнате ровно столько, сколько в
                // ней уходят. Чужая отметка доживёт до `TYPING_TIMEOUT`, больше
                // она ничем не обязана.
                if room && state == "gone" {
                    tracing::debug!("chat state {state} from {from} ignored in a room");
                    return;
                }
                let sender = if room { from.to_string() } else { bare.to_string() };
                // Зажигает только `composing`, всё остальное гасит. Раньше
                // `paused` дописывал в Status вторую строку, а `active`,
                // `inactive` и `gone` уходили в debug-лог: собеседник закрыл
                // чат и ушёл, а «печатает…» осталось висеть в скроллбэке
                // навсегда — и в том буфере, где его никто не ждёт.
                self.set_typing(&sender, state == "composing", Instant::now());
                tracing::debug!("chat state {state} from {from}");
            }
            XmppEvent::MessageReceipt { id, from } => {
                let nick = from.node()
                    .map(|n| n.as_ref())
                    .unwrap_or("?");
                self.buffers.push_message(status_idx, format!("✓ {nick} received [{id}]"));
            }
            XmppEvent::MoodReceived { from, mood, text } => {
                // Настроение принадлежит контакту, а не сессии: `mood`
                // приходит с ресурсом (`alice@example.org/телефон`), а ростер
                // ключуется по голому JID. Под полным JID отметка была бы
                // недостижима для ростера и заводилась бы на каждый девайс.
                let bare = from.to_bare().to_string();
                let old = self.contact_moods.insert(bare.clone(), mood.clone());
                let display_mood = match &text {
                    Some(t) if !t.is_empty() => format!("{mood} ({t})"),
                    _ => mood.clone(),
                };
                // Показываем в статус-буфере
                let nick = from.node()
                    .map(|n| n.as_ref())
                    .unwrap_or(&bare);
                if old.as_ref() != Some(&mood) {
                    self.buffers.push_message(status_idx, format!("🎭 {nick} mood: {display_mood}"));
                }
            }
            XmppEvent::OxSignature { from, valid, fingerprint } => {
                let from_str = from.to_string();
                let bare = crate::xmpp::bare_key(&from_str);
                // Сохраняем результат подписи для маркировки следующего сообщения
                self.ox_sig_status.insert(bare.clone(), valid);
                let nick: &str = from.node()
                    .map(|n| n.as_ref())
                    .unwrap_or(&from_str);
                if valid {
                    if let Some(fpr) = fingerprint {
                        self.buffers.push_message(status_idx, format!("🔑 {nick} signed (OX v4: {fpr:.16}…)"));
                    } else {
                        self.buffers.push_message(status_idx, format!("🔑 {nick} signed (OX)"));
                    }
                } else {
                    self.buffers.push_message(status_idx, format!("⚠ {nick} OX signature INVALID"));
                }
            }
            XmppEvent::SmStatus { active, resumed } => {
                self.sm_active = active;
                if resumed {
                    self.sm_resumed = true;
                    self.buffers.push_message(status_idx, "↻ Stream resumed (SM)".into());
                }
                if !active {
                    self.sm_resumed = false;
                }
                tracing::debug!("SM status: active={active}, resumed={resumed}");
            }
            XmppEvent::OxStatus { active, fingerprint } => {
                self.ox_active = active;
                if let Some(fpr) = fingerprint {
                    self.ox_fingerprint = Some(fpr);
                } else if !active {
                    self.ox_fingerprint = None;
                }
                tracing::debug!("OX status: active={active}, fingerprint={:?}", self.ox_fingerprint);
            }
            XmppEvent::OxKeyCached { jid, fingerprint } => {
                // Обновляем или добавляем запись; удаляем старую, если jid совпадает
                self.ox_cached_keys.retain(|(j, _)| j != &jid);
                self.ox_cached_keys.push((jid, fingerprint));
                tracing::debug!("OX key cached, total keys: {}", self.ox_cached_keys.len());
            }
            XmppEvent::Roster { items } => {
                // IQ-ростер пришёл с сервера: обновляем группы контактов.
                // Presence-построенные записи уже есть; добавляем к ним группы.
                for ri in items {
                    let nkey = roster_key(&ri.jid);
                    tracing::debug!("roster IQ: key='{nkey}' ri.jid='{}' name={:?} groups={:?}",
                        ri.jid, ri.name, ri.groups);
                    if let Some(existing) = self.roster.get_mut(&nkey) {
                        tracing::debug!("roster IQ FOUND key='{nkey}': old groups={:?} roster_name={:?} presence={:?} display='{}'",
                            existing.groups, existing.roster_name, existing.presence, existing.display);
                        existing.groups = ri.groups;
                        existing.roster_name = ri.name.clone();
                        if let Some(n) = ri.name {
                            existing.display = format!("{}{n}", presence_icon(existing.presence));
                        } else {
                            let nick = ri.jid.split('@').next().unwrap_or(&ri.jid).to_string();
                            existing.display = format!("{}{nick}", presence_icon(existing.presence));
                        }
                        tracing::debug!("roster IQ AFTER update: groups={:?} roster_name={:?} presence={:?} display='{}'",
                            existing.groups, existing.roster_name, existing.presence, existing.display);
                    } else {
                        let nick = ri.name.clone().unwrap_or_else(|| {
                            ri.jid.split('@').next().unwrap_or(&ri.jid).to_string()
                        });
                        tracing::debug!("roster IQ NEW key='{nkey}': inserting with nick='{nick}'");
                        self.roster.insert(nkey, RosterEntry {
                            jid: roster_key(&ri.jid),
                            display: format!("– {nick}"),
                            presence: RosterPresence::Offline,
                            groups: ri.groups,
                            roster_name: ri.name,
                        });
                    }
                }
            }
            XmppEvent::RosterRemove { jid } => {
                // Удаляем контакт из UI-ростера.
                let key = roster_key(&jid);
                self.roster.remove(&key);
                // Закрываем буфер, если открыт (страховка — /remove уже
                // закрыл его, но мог не найти по JID).
                if let Some(idx) = self.buffers.find_by_jid(&jid) {
                    self.buffers.remove(idx);
                }
                // Очищаем SQLite-историю.
                if let Some(h) = &self.history {
                    if let Ok(history) = h.lock() {
                        if let Ok(j) = jid.parse::<Jid>() {
                            let _ = history.delete_thread(&j.to_bare().to_string());
                        }
                    }
                }
                tracing::info!("RosterRemove: {jid} — removed from roster, buffer, and history");
            }
            XmppEvent::FileTransfer(event) => {
                self.handle_ft_event(event);
            }
            XmppEvent::SearchResult { query, items, lines } => {
                let idx = match &query {
                    Some(q) => self.search_buffer_for(q),
                    None => status_idx,
                };

                if !items.is_empty() {
                    // Группируем по jid_remote, сохраняя хронологический порядок
                    let mut groups: std::collections::BTreeMap<String, Vec<&crate::history::SearchResultItem>>
                        = std::collections::BTreeMap::new();
                    for item in &items {
                        groups.entry(item.jid_remote.clone()).or_default().push(item);
                    }

                    let mut output_lines: Vec<String> = Vec::new();
                    let query_str = query.as_deref().unwrap_or("?");
                    output_lines.push(format!("🔍 Search results for '{query_str}' ({}):", items.len()));
                    output_lines.push(String::new());

                    let total_groups = groups.len();
                    for (gidx, (jid, group_items)) in groups.iter().enumerate() {
                        output_lines.push(format!("── {} ({}) ──", jid, group_items.len()));
                        for item in group_items {
                            // Контекст до
                            for ctx in &item.context_before {
                                output_lines.push(ctx.clone());
                            }
                            // Совпадение
                            let dir = match item.direction {
                                crate::history::Direction::Incoming => "→",
                                crate::history::Direction::Outgoing => "←",
                            };
                            let ts = self.format_stamp(item.timestamp);
                            output_lines.push(format!("  {dir} [{ts}] {}", item.body));
                            // Контекст после
                            for ctx in &item.context_after {
                                output_lines.push(ctx.clone());
                            }
                            // Пустая строка между результатами (кроме последнего в группе)
                            output_lines.push(String::new());
                        }
                        // Пустая строка между группами
                        if gidx + 1 < total_groups {
                            output_lines.push(String::new());
                        }
                    }

                    let buf = &mut self.buffers.buffers[idx];
                    buf.clear_lines();
                    for line in output_lines {
                        buf.push(line);
                    }
                    self.search_result_items.insert(idx, items);
                } else if !lines.is_empty() {
                    // Текстовые строки (MAM-ошибки с query: None идут в статус-буфер)
                    for line in &lines {
                        self.buffers.push_message(idx, line.clone());
                    }
                }
            }
            XmppEvent::MamFinished { complete, target, rsm_after, rsm_first } => {
                if let Some(ref target) = target {
                    let key = target.to_bare().to_string();
                    let buf_msg_count = self.buffers.find_by_jid(&key)
                        .map(|idx| self.buffers.buffers[idx].messages.len())
                        .unwrap_or(0);

                    let result = self.mam_engine.on_finished(
                        target, complete, rsm_after, rsm_first, buf_msg_count,
                    );

                    // Показываем статус пользователю (в буфер контакта, не активный)
                    for event in &result.events {
                        match event {
                            MamEvent::Progress { jid, message }
                            | MamEvent::Complete { jid, message } => {
                                tracing::info!("MAM: {jid} — {message}");
                                if let Some(buf_idx) = self.buffers.find_by_jid(jid) {
                                    self.buffers.buffers[buf_idx].push(message.clone().into());
                                }
                            }
                            MamEvent::SessionDone { jid } => {
                                tracing::debug!("MAM session done: {jid}");
                            }
                            _ => {}
                        }
                    }

                    // Отправляем команды (RSM-продолжение, следующий чанк и т.д.)
                    self.send_commands(result.commands);
                }
            }
            XmppEvent::BookmarksUpdated { items } => {
                tracing::debug!("Bookmarks updated: {} items", items.len());
                self.bookmarks = items;
                // Если буфер букмарков открыт — обновляем его содержимое.
                if let Some(b_idx) = self.buffers.buffers.iter().position(|b| {
                    b.kind == crate::buffer::BufferKind::Bookmarks
                }) {
                    let save_active = self.buffers.active;
                    self.buffers.activate(b_idx);
                    self.populate_bookmarks_buffer();
                    self.buffers.activate(save_active);
                }
            }
        }
    }

    /// Вызывается при каждом нажатии клавиши в поле ввода.
    pub fn on_typed(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        self.last_typed = Instant::now();
        if !self.composing_sent {
            self.composing_sent = true;
            // Тот же адрес, что у `send_chat`, `check_composing_timer` и ветки
            // FocusLost — `current_target`, а не `active_jid()`. Иначе после
            // `/msg` или клика по JID «composing» уходит в старый буфер, а
            // «paused» по настоящему адресу, и у первого собеседника индикатор
            // «печатает…» остаётся навсегда.
            if let Some(target) = self.current_target.clone() {
                if let Ok(to) = target.parse::<Jid>() {
                    let groupchat = conversation_is_a_room(self, &to);
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "composing".into(),
                        groupchat,
                    });
                }
            }
        }
    }

    /// Проверяет, не пора ли отправить paused.
    fn check_composing_timer(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        if self.composing_sent && self.last_typed.elapsed() > Duration::from_secs(2) {
            self.composing_sent = false;
            if let Some(target) = &self.current_target {
                if let Ok(to) = target.parse::<Jid>() {
                    let groupchat = conversation_is_a_room(self, &to);
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "paused".into(),
                        groupchat,
                    });
                }
            }
        }
    }

    /// Запомнить или снять отметку «печатает» для адресата: голого JID
    /// контакта в 1-на-1 и полного — у участника комнаты.
    ///
    /// `now` передаётся извне, а не берётся внутри: иначе срок годности
    /// отметки нельзя было бы проверить нигде, кроме как проспав минуту.
    /// Заодно чистит протухшие отметки — иначе список рос бы на каждый
    /// приходящий `composing` до конца сессии.
    fn set_typing(&mut self, jid: &str, typing: bool, now: Instant) {
        self.typing.retain(|(other, _)| other != jid);
        if typing {
            self.typing.push((jid.to_string(), now));
        }
        self.typing
            .retain(|(_, at)| now.saturating_duration_since(*at) < TYPING_TIMEOUT);
    }

    /// Печатает ли владелец этого разговора. Ключ отметки — адресат приехавшей
    /// станции, а спрашивается она адресом открытого буфера; в комнате это разные
    /// адреса (`room@conf/nick` против `room@conf`), поэтому сравниваются голые
    /// JID. Знак «кто-то в комнате печатает» держится, пока печать свежа у
    /// любого участника, и гаснет вместе с последней свежей отметкой, а не с
    /// первым чужим `paused`.
    pub fn is_typing(&self, jid: &str, now: Instant) -> bool {
        self.typing
            .iter()
            .any(|(key, at)| {
                same_conversation(key, jid)
                    && now.saturating_duration_since(*at) < TYPING_TIMEOUT
            })
    }

    /// Обновить подсветку ошибок в строке ввода.
    pub fn update_spell_highlights(&mut self) {
        let checker = match &self.spell_checker {
            Some(c) if c.is_available() => c,
            _ => return,
        };

        // Собираем подсветки, чтобы избежать borrow conflict с self.input
        let mut highlights: Vec<((usize, usize), (usize, usize))> = Vec::new();
        let error_style = self.theme.error_style();

        // Пересчёт — только когда изменился ввод или тема: цикл рисования
        // зовёт эту функцию на каждом витке, а без проверки на длинной строке
        // словарь перебирался бы по несколько раз за нажатие клавиши.
        let key = (self.input.lines().to_vec(), error_style);
        if self.spell_highlights_for.as_ref() == Some(&key) {
            return;
        }

        for (row, line) in self.input.lines().iter().enumerate() {
            let results = checker.check_line(line);
            for (_word, start, end, result) in &results {
                if matches!(result, crate::spell::SpellCheckResult::Misspelled) {
                    highlights.push(((row, *start), (row, *end)));
                }
            }
        }

        // Очищаем старые и применяем новые подсветки
        self.input.clear_custom_highlight();
        for (range_start, range_end) in highlights {
            self.input.custom_highlight((range_start, range_end), error_style, 1);
        }
        self.spell_highlights_for = Some(key);
    }
}

/// Текущее время как HH:MM (локальное). Используется для статусных строк,
/// где полная дата не нужна.
pub fn now() -> String {
    use time::OffsetDateTime;
    let local = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    format!("{:02}:{:02}", local.hour(), local.minute())
}

/// Форматировать Unix timestamp (i64) как HH:MM (UTC fallback).
/// Для чатов используйте [`format_ts_config`] или метод `App::format_stamp`.
pub fn format_ts_unix(ts: i64) -> String {
    if let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ts) {
        format!("{:02}:{:02}", dt.hour(), dt.minute())
    } else {
        "??:??".into()
    }
}

/// Формат временной метки для отображения в чате с учётом настроек.
///
/// * `ts` — Unix timestamp (i64).
/// * `show_date` — показывать ли дату (поле `show_dates`).
/// * `fmt` — строковый формат: `"time"`, `"datetime"`, `"date"`, `"iso"`, `"relative"`.
pub fn format_ts_config(ts: i64, show_date: bool, fmt: &str) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ts) else {
        return "??:??".into();
    };

    // Пробуем локальный пояс, иначе UTC
    let local = time::OffsetDateTime::now_local()
        .ok()
        .map(|now| {
            let offset = now.offset();
            dt.to_offset(offset)
        })
        .unwrap_or(dt);

    // Базовый «всегда время»
    let time_str = if fmt == "iso" {
        // ISO 8601 / RFC 3339 — всегда UTC
        return dt.format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| "??:??".into());
    } else {
        format!("{:02}:{:02}", local.hour(), local.minute())
    };

    if !show_date {
        return time_str;
    }

    match fmt {
        "time" => time_str,
        "datetime" => {
            format!(
                "{:04}-{:02}-{:02} {}",
                local.year(), local.month() as u8, local.day(),
                time_str,
            )
        }
        "date" => {
            format!("{:04}-{:02}-{:02}", local.year(), local.month() as u8, local.day())
        }
        "relative" => {
            let today = time::OffsetDateTime::now_local()
                .ok()
                .map(|n| n.date())
                .unwrap_or_else(|| dt.date());
            let msg_date = local.date();
            if msg_date == today {
                time_str
            } else if msg_date == today.previous_day().unwrap_or(today) {
                format!("Yesterday {}", time_str)
            } else {
                // Если в пределах недели — день недели
                let days_diff = (today - msg_date).whole_days();
                if days_diff < 7 {
                    let day_name = match msg_date.weekday() {
                        time::Weekday::Monday => "Mon",
                        time::Weekday::Tuesday => "Tue",
                        time::Weekday::Wednesday => "Wed",
                        time::Weekday::Thursday => "Thu",
                        time::Weekday::Friday => "Fri",
                        time::Weekday::Saturday => "Sat",
                        time::Weekday::Sunday => "Sun",
                    };
                    format!("{day_name} {time_str}")
                } else {
                    format!("{:04}-{:02}-{:02} {}", local.year(), local.month() as u8, local.day(), time_str)
                }
            }
        }
        _ => {
            // Неизвестный формат — fallback на time
            time_str
        }
    }
}

/// Запустить TUI.
pub async fn run_tui(
    jid: String,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    spell_checker: Option<SpellChecker>,
    ui: UiConfig,
    theme: Theme,
    ox_enabled: bool,
    history: Option<Arc<Mutex<History>>>,
    mam_min_messages: u32,
) -> color_eyre::Result<()> {
    // Инициализация ratatui
    crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    // Guard заводится сразу после входа в alternate screen: любая ошибка ниже
    // (raw mode, детект возможностей, enable_all) обязана вернуть терминал, а
    // не бросить пользователя в альтернативном экране с включённым курсором.
    let mut guard = TerminalGuard::new();
    crossterm::terminal::enable_raw_mode()?;

    // Terminal capabilities detection + enable advanced protocols
    let mut caps = TerminalCapabilities::detect()?;
    // Захват мыши — только когда она включена в конфиге. Иначе терминал
    // перестаёт отдавать колесо в собственный скролл-экран и перестаёт
    // выделять текст, а `handle_mouse` всё равно игнорирует каждое событие:
    // пользователь получает меньше, чем терминал без поддержки мыши.
    caps.mouse_capture = ui.mouse.enabled;
    caps.enable_all(&mut std::io::stdout())?;
    guard.arm(&caps);

    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(jid, spell_checker, ui, theme, ox_enabled, history);
    app.mam_engine.set_min_messages(mam_min_messages);
    run_loop(&caps, &mut terminal, &mut app, xmpp_event_rx, xmpp_cmd_tx).await?;

    // Восстановление (идемпотентно: Drop после него — пустой)
    guard.restore()?;
    Ok(())
}

/// Guard: восстанавливает протоколы ввода и терминал при выходе или панике.
pub struct TerminalGuard {
    /// Включённые протоколы ввода. `None` — пока `enable_all` не отработал:
    /// выключать тогда нечего, но экран и raw mode всё равно возвращаем.
    caps: Option<TerminalCapabilities>,
    restored: bool,
}

impl TerminalGuard {
    pub fn new() -> Self {
        Self { caps: None, restored: false }
    }

    /// Запомнить, что продвинутые протоколы включены — их надо выключить.
    pub fn arm(&mut self, caps: &TerminalCapabilities) {
        self.caps = Some(caps.clone());
    }

    /// Вернуть терминал в исходное состояние. Идемпотентно.
    ///
    /// Все шаги выполняются всегда, даже если предыдущий вернул ошибку:
    /// терминал надо возвращать к жизни до конца. Ошибку отдаём наружу, но не
    /// вместо остальных шагов.
    pub fn restore(&mut self) -> std::io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        let protocols = match &self.caps {
            Some(caps) => caps.disable_all(&mut std::io::stdout()),
            None => Ok(()),
        };
        let raw = crossterm::terminal::disable_raw_mode();
        let screen =
            crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
        protocols.and(raw).and(screen)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // На штатном пути restore() уже вызван; здесь остаётся только паника
        // и ранний выход по `?`.
        let _ = self.restore();
    }
}

/// Сигналы, по которым TUI обязан закрыться штатно.
///
/// Без обработчика SIGHUP и SIGTERM убивают процесс дефолтным действием:
/// терминал остаётся в alternate screen с включённым raw mode, mouse capture и
/// kitty-флагами, а XMPP-задача не успевает отослать `unavailable`. Обработчик
/// превращает сигнал в тот же путь, что и `q` на пустой строке: Disconnect в
/// командный канал и обычный teardown.
pub struct Signals {
    #[cfg(unix)]
    pub streams: Vec<(&'static str, tokio::signal::unix::Signal)>,
}

impl Signals {
    /// Зарегистрировать обработчики. Сигнал, который в этом окружении
    /// зарегистрировать не вышло, не роняет клиент — он просто остаётся без
    /// обработчика (ошибка в журнал).
    #[cfg(unix)]
    pub fn new() -> Self {
        use tokio::signal::unix::SignalKind;
        let mut streams = Vec::new();
        for (name, kind) in [
            ("SIGHUP", SignalKind::hangup()),
            ("SIGINT", SignalKind::interrupt()),
            ("SIGTERM", SignalKind::terminate()),
        ] {
            match tokio::signal::unix::signal(kind) {
                Ok(signal) => streams.push((name, signal)),
                Err(e) => tracing::warn!("no handler for {name}: {e}"),
            }
        }
        Self { streams }
    }

    /// Имя первого пришедшего сигнала.
    #[cfg(unix)]
    pub async fn recv(&mut self) -> Option<&'static str> {
        use std::task::Poll;
        std::future::poll_fn(|cx| {
            for (name, signal) in self.streams.iter_mut() {
                if let Poll::Ready(Some(())) = signal.poll_recv(cx) {
                    return Poll::Ready(Some(*name));
                }
            }
            Poll::Pending
        })
        .await
    }

    #[cfg(not(unix))]
    pub fn new() -> Self {
        Self {}
    }

    /// На не-Unix ветка select'а должна никогда не срабатывать.
    #[cfg(not(unix))]
    pub async fn recv(&mut self) -> Option<&'static str> {
        std::future::pending::<()>().await;
        None
    }
}

/// Означает ли результат `xmpp_event_rx.recv()`, что XMPP-задачи больше нет.
///
/// `None` приходит, когда канал событий закрыт, а его единственный держатель
/// живёт внутри XMPP-задачи (`XmppClient` наружу отдаёт только канал команд).
/// После `XmppCommand::Disconnect` задача возвращает `Ok(())` навсегда —
/// реконнекта не будет, а каждый последующий ввод TUI уйдёт в закрытый канал
/// команд и исчезнет молча. Продолжать цикл значит держать живую мёртвую
/// оболочку с бегающим курсором.
///
/// `Disconnected` аргументом не является: его шлёт и обрыв потока перед
/// переподключением, поэтому на него выходить нельзя.
pub fn xmpp_task_gone(event: Option<&XmppEvent>) -> bool {
    event.is_none()
}

/// Нажатие, которое завершает клиента: `Ctrl+q` на пустой вводной зоне
/// (`/quit` тоже работает).
///
/// Вынесено из `run_loop`: ветка внутри цикла событий недоступна тесту — а
/// именно в ней и прятался дефект.
pub fn is_quit_key(key: &KeyEvent, input: &TextArea<'static>) -> bool {
    matches!(key.code, KeyCode::Char('q'))
        && key.modifiers == KeyModifiers::CONTROL
        && input.lines().iter().all(|line| line.trim().is_empty())
}

async fn run_loop(
    caps: &TerminalCapabilities,
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
) -> color_eyre::Result<()> {
    let mut should_quit = false;
    let mut signals = Signals::new();
    // Флаг «есть что перерисовать»: взводится при любом XMPP-событии или
    // действии пользователя; снимается после рендера. Позволяет не дёргать
    // `terminal.draw()` впустую, что и было главной причиной 20% CPU.
    let mut dirty = true;
    // Момент последнего рендера. Когда `dirty == false`, а время ушло дальше
    // `render_idle_ms`, рендер всё равно происходит — для обновления
    // composing-индикаторов, курсора и прочего, что должно тикать само.
    let mut last_render = tokio::time::Instant::now();

    // Сохраняем cmd_tx в App для автоподгрузки истории и других нужд
    app.cmd_tx = Some(xmpp_cmd_tx.clone());

    /// Максимум XMPP-событий за один кадр: больше — меньше задержка ввода,
    /// меньше — дольше разгребается лавина (MAM/Carbons). 5 — разумный
    /// компромисс: события мелкие (форматирование строки, push в буфер).
    const MAX_EVENTS_PER_TICK: usize = 5;

    loop {
        // 1. Неблокирующий приём XMPP-событий — до N за кадр.
        for _ in 0..MAX_EVENTS_PER_TICK {
            match xmpp_event_rx.try_recv() {
                Ok(event) => {
                    dirty = true;
                    if xmpp_task_gone(Some(&event)) {
                        tracing::info!("канал XMPP-событий закрыт — задача завершилась, выхожу из цикла");
                        should_quit = true;
                        break;
                    }
                    app.handle_xmpp_event(event);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    should_quit = true;
                    break;
                }
            }
        }
        if should_quit || app.quit_requested {
            break;
        }

        // 1b. Debounce для Ctrl+F: если поисковый запрос менялся менее 100 мс
        //     назад — ждём тишины, иначе пересчитываем совпадения.
        if app.search_pending {
            if let Some(last) = app.search_last_edit {
                if last.elapsed() >= Duration::from_millis(100) {
                    app.rebuild_search_matches();
                    app.search_pending = false;
                    app.search_last_edit = None;
                    dirty = true;
                }
            }
        }

        // 2. Рендер — только если есть изменения (dirty) или истёк idle-таймер
        //    (force_render, для обновления composing-индикаторов, курсора и пр.).
        // idle_ms: частота рендера в простое. При фокусе — из конфига (мин. 50 мс),
        // без фокуса — ×10 (1000–5000 мс). 50 мс снизу — чтобы пульс composing
        // (50 мс tick_rate по XEP-0085) не терял такты.
        let idle_ms = if app.focused {
            app.ui.render_idle_ms.max(50)
        } else {
            (app.ui.render_idle_ms * 10).min(5000).max(1000)
        };
        let force_render = last_render.elapsed()
            >= tokio::time::Duration::from_millis(idle_ms);
        if dirty || force_render {
            app.update_spell_highlights();
            render_with_sync(caps, terminal, |f| ui(f, app))?;
            // check_composing_timer живёт здесь, а не на отдельном тике:
            // после любого ввода рендер взводит dirty, так что таймер сработает;
            // в простое — force_render подхватит.
            app.check_composing_timer(&xmpp_cmd_tx);
            last_render = tokio::time::Instant::now();
            dirty = false;
        }

        // 3. Ввод — блокирующий `poll(idle_ms)` вместо старого 5-мс busy-poll.
        //    Пока нет событий, поток просто спит — 0% CPU. Когда клавиша
        //    нажата, poll возвращается мгновенно, и мы обрабатываем ввод.
        if event::poll(tokio::time::Duration::from_millis(idle_ms))? {
            let crossterm_event = event::read()?;
            dirty = true;
            match crossterm_event {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Press {
                        // ── TOFU challenge: y/n/Esc ────────────────────────
                        if let Some((ref host, _)) = app.tofu_challenge {
                            // Захватываем клавиши, пока ждём ответа
                            match key.code {
                                KeyCode::Char('y') | KeyCode::Char('Y') => {
                                    let _ = xmpp_cmd_tx.send(XmppCommand::TofuResponse {
                                        host: host.clone(),
                                        accept: true,
                                    });
                                    app.buffers.push_message(0, "✓ TOFU: certificate accepted".to_string());
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                KeyCode::Char('n') | KeyCode::Char('N') => {
                                    let _ = xmpp_cmd_tx.send(XmppCommand::TofuResponse {
                                        host: host.clone(),
                                        accept: false,
                                    });
                                    app.buffers.push_message(0, "✗ TOFU: certificate rejected".to_string());
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                KeyCode::Esc => {
                                    let _ = xmpp_cmd_tx.send(XmppCommand::TofuResponse {
                                        host: host.clone(),
                                        accept: false,
                                    });
                                    app.buffers.push_message(0, "TOFU: confirmation skipped (Esc)".to_string());
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                _ => continue, // игнорируем другие клавиши
                            }
                        }

                        // Если открыто контекстное меню — обрабатываем навигацию в нём
                        if app.context_menu.visible {
                            match key.code {
                                KeyCode::Up => {
                                    app.context_menu.selected = app.context_menu.selected.saturating_sub(1);
                                }
                                KeyCode::Down => {
                                    let max = app.context_menu.items.len().saturating_sub(1);
                                    app.context_menu.selected = usize::min(app.context_menu.selected + 1, max);
                                }
                                KeyCode::Enter => {
                                    let action = app.context_menu.items[app.context_menu.selected].action;
                                    app.context_menu.visible = false;
                                    execute_menu_action(action, app);
                                }
                                KeyCode::Esc => {
                                    app.context_menu.visible = false;
                                }
                                _ => {
                                    // Любая другая клавиша закрывает меню
                                    app.context_menu.visible = false;
                                }
                            }
                            continue;
                        }

                        // Режим поиска по буферу (Ctrl+F). Клавиши поиска
                        // перехватываются, навигация (скролл, Menu) падает
                        // в основной хендлер — пользователь может крутить
                        // чат, не выходя из поиска.
                        if app.search_active {
                            let consumed = match key.code {
                                KeyCode::Esc => {
                                    app.exit_search();
                                    true
                                }
                                KeyCode::Enter if key.modifiers.bits() == 0 => {
                                    if app.search_query.is_empty() {
                                        app.exit_search();
                                    } else {
                                        app.search_next_match();
                                    }
                                    true
                                }
                                KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                                    app.search_prev_match();
                                    true
                                }
                                KeyCode::Backspace => {
                                    app.search_query.pop();
                                    app.search_pending = true;
                                    app.search_last_edit = Some(Instant::now());
                                    true
                                }
                                KeyCode::Char(c) => {
                                    app.search_query.push(c);
                                    app.search_pending = true;
                                    app.search_last_edit = Some(Instant::now());
                                    true
                                }
                                // PageUp/PageDown/Home/End/Menu/F10 — не consumed,
                                // пусть обработаются основным хендлером
                                KeyCode::PageUp | KeyCode::PageDown
                                | KeyCode::Home | KeyCode::End
                                | KeyCode::Menu | KeyCode::F(10) => false,
                                // Все остальные клавиши в режиме поиска глушим
                                _ => true,
                            };
                            if consumed { continue; }
                            // fall through — скролл, меню и т.п.
                        }

                        // Режим копирования (выбор нескольких сообщений).
                        if app.copy_mode {
                            match key.code {
                                KeyCode::Esc | KeyCode::Char('q') => {
                                    app.exit_copy_mode();
                                }
                                KeyCode::Up | KeyCode::Char('k') => {
                                    if let Some(screen) = app_screen(terminal, app) {
                                        scroll_chat(app, &screen, -1);
                                    }
                                }
                                KeyCode::Down | KeyCode::Char('j') => {
                                    if let Some(screen) = app_screen(terminal, app) {
                                        scroll_chat(app, &screen, 1);
                                    }
                                }
                                KeyCode::Char(' ') | KeyCode::Enter => {
                                    if let Some(screen) = app_screen(terminal, app) {
                                        let buf = app.buffers.active();
                                        let h = screen.chat_inner.height as usize;
                                        let (start, _) = buf.visible_window(h);
                                        app.toggle_copy_selection(start);
                                    }
                                }
                                KeyCode::Char('a') => {
                                    let buf = app.buffers.active();
                                    for i in 0..buf.messages.len() {
                                        app.copy_selection.insert(i);
                                    }
                                }
                                KeyCode::Char('c') => {
                                    app.copy_selected(true);
                                    let n = app.copy_selection.len();
                                    app.exit_copy_mode();
                                    app.buffers.push_message(0, format!("✓ Скопировано {n} сообщений (с форматированием)"));
                                }
                                KeyCode::Char('p') => {
                                    app.copy_selected(false);
                                    let n = app.copy_selection.len();
                                    app.exit_copy_mode();
                                    app.buffers.push_message(0, format!("✓ Скопировано {n} сообщений (без форматирования)"));
                                }
                                _ => {}
                            }
                            continue;
                        }

                        // Фокус на ростере — навигация по списку контактов
                        if app.focus == FocusTarget::Roster {
                            match key.code {
                                KeyCode::Up => {
                                    let (grouped, idx) = build_grouped_roster(app);
                                    let total = grouped.len();
                                    if total == 0 { continue; }
                                    let mut sel = app.roster_selected.saturating_sub(1);
                                    // Пропускаем заголовки групп (None в idx)
                                    while sel > 0 && idx.get(sel).is_some_and(|inner| inner.is_none()) {
                                        sel = sel.saturating_sub(1);
                                    }
                                    // sel может стать 0, и это может быть заголовок — проверяем
                                    if idx.get(sel).is_some_and(|inner| inner.is_some()) {
                                        app.roster_selected = sel;
                                        // Авто-скролл вверх
                                        if sel < app.roster_offset {
                                            app.roster_offset = sel;
                                        }
                                    }
                                }
                                KeyCode::Down => {
                                    let (grouped, idx) = build_grouped_roster(app);
                                    let total = grouped.len();
                                    if total == 0 { continue; }
                                    if app.roster_selected + 1 < total {
                                        let mut sel = app.roster_selected + 1;
                                        while sel < total && idx.get(sel).is_some_and(|inner| inner.is_none()) {
                                            sel += 1;
                                        }
                                        if sel < total && idx.get(sel).is_some_and(|inner| inner.is_some()) {
                                            app.roster_selected = sel;
                                            // Авто-скролл вниз
                                            let vis = app.roster_visible_height.get();
                                            if vis > 0 && sel >= app.roster_offset + vis {
                                                let new_off = sel.saturating_add(1).saturating_sub(vis);
                                                app.roster_offset = new_off.min(total.saturating_sub(vis).max(1));
                                            }
                                        }
                                    }
                                }
                                // Home/End в ростере — прыжок к первому/последнему контакту
                                KeyCode::Home => {
                                    let (grouped, idx) = build_grouped_roster(app);
                                    let total = grouped.len();
                                    if total == 0 { continue; }
                                    // Ищем первый контакт (не заголовок)
                                    let first = (0..total).find(|&i| idx[i].is_some()).unwrap_or(0);
                                    app.roster_selected = first;
                                    app.roster_offset = 0;
                                }
                                KeyCode::End => {
                                    let (grouped, idx) = build_grouped_roster(app);
                                    let total = grouped.len();
                                    if total == 0 { continue; }
                                    // Ищем последний контакт (не заголовок)
                                    let last = (0..total).rev().find(|&i| idx[i].is_some()).unwrap_or(0);
                                    app.roster_selected = last;
                                    // Авто-скролл вниз
                                    let vis = app.roster_visible_height.get().max(1);
                                    let vis = if vis >= total { 0 } else { total - vis };
                                    app.roster_offset = if last < vis { 0 } else { last.saturating_add(1).saturating_sub(vis) };
                                }
                                KeyCode::Enter => {
                                    let (_, idx) = build_grouped_roster(app);
                                    if let Some(Some(key)) = idx.get(app.roster_selected) {
                                        if let Some(entry) = app.roster.get(key.as_str()) {
                                            let jid = entry.jid.clone();
                                            let buf_idx = app.buffers.get_or_create_chat(&jid);
                                            app.activate_buffer(buf_idx);
                                            active_chat_log_mut(app).push(format!("→ Target set to {jid}"));
                                        }
                                    }
                                    app.focus = FocusTarget::Input;
                                }
                                KeyCode::Esc | KeyCode::Tab => {
                                    app.focus = FocusTarget::Input;
                                }
                                _ => {
                                    app.focus = FocusTarget::Input;
                                    app.input.input(key);
                                    app.on_typed(&xmpp_cmd_tx);
                                }
                            }
                            continue;
                        }

                        match key.code {
                            // Quit (только когда поле ввода пусто)
                            _ if is_quit_key(&key, &app.input) => {
                                let _ = xmpp_cmd_tx.send(XmppCommand::Disconnect);
                                should_quit = true;
                            }
                            // Enter без модификаторов → отправить сообщение
                            // (в search-буфере — прыгнуть в чат)
                            KeyCode::Enter if key.modifiers.bits() == 0 => {
                                if app.buffers.active().kind == crate::buffer::BufferKind::Search {
                                    if let Some((jid, ts)) = app.search_item_at_scroll() {
                                        app.jump_to_search_result(&jid, ts);
                                        continue;
                                    }
                                }
                                submit_input(app, &xmpp_cmd_tx);
                                // После отправки → active, сбрасываем composing
                                app.composing_sent = false;
                                app.last_typed = Instant::now();
                                if let Some(target) = &app.current_target {
                                    if let Ok(to) = target.parse::<Jid>() {
                                        let groupchat = conversation_is_a_room(app, &to);
                                        let _ = xmpp_cmd_tx.send(XmppCommand::SendChatState {
                                            to,
                                            state: "active".into(),
                                            groupchat,
                                        });
                                    }
                                }
                            }
                            // Alt+Enter → отправить (альтернатива)
                            KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT) => {
                                submit_input(app, &xmpp_cmd_tx);
                            }
                            // Shift+Enter → новая строка
                            KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.input.input(key);
                                app.tab_state = None;
                                app.on_typed(&xmpp_cmd_tx);
                            }
                            // Переключение буферов (Ctrl+Tab / Ctrl+PgUp-Dn / Alt+N/P)
                            // ДО скролла — Ctrl+PageUp/PageDown должны
                            // переключать буферы, а не скроллить чат.
                            KeyCode::Tab if key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.exit_search();
                                app.buffers.next(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::BackTab if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                app.exit_search();
                                app.buffers.prev(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::Tab if key.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT) => {
                                app.exit_search();
                                app.buffers.prev(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::PageDown if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                app.exit_search();
                                app.buffers.next(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::PageUp if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                app.exit_search();
                                app.buffers.prev(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::ALT) => {
                                app.exit_search();
                                app.buffers.next(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::ALT) => {
                                app.exit_search();
                                app.buffers.prev(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            // Скролл
                            KeyCode::PageUp => {
                                let chat_height = if let Some(screen) = app_screen(terminal, app) {
                                    scroll_chat(app, &screen, 10);
                                    Some(screen.chat_inner.height as usize)
                                } else {
                                    None
                                };
                                app.try_auto_load_more(chat_height);
                            }
                            KeyCode::PageDown => {
                                if let Some(screen) = app_screen(terminal, app) {
                                    scroll_chat(app, &screen, -10);
                                }
                            }
                            // Home/End — прыжок в начало/конец буфера
                            KeyCode::Home => {
                                let top = active_chat_log(app).len().saturating_sub(1);
                                app.buffers.active_mut().set_scroll(top);
                            }
                            KeyCode::End => {
                                app.buffers.active_mut().scroll_to_bottom();
                            }
                            // Навигация по истории ввода
                            KeyCode::Up => {
                                app.history_previous();
                            }
                            KeyCode::Down => {
                                app.history_next();
                            }
                            // Esc — фокус на ростер
                            KeyCode::Esc if app.focus == FocusTarget::Input => {
                                app.focus = FocusTarget::Roster;
                            }
                            // Menu / Shift+F10 — контекстное меню с клавиатуры
                            // на первом видимом сообщении чата.
                            KeyCode::Menu | KeyCode::F(10) => {
                                if let Ok(size) = terminal.size() {
                                    let area = Rect::new(0, 0, size.width, size.height);
                                    let screen = screen_layout(
                                        area,
                                        app.tab_visible(),
                                        app.roster_width(),
                                        app.input_height(area.height),
                                    );
                                    // Открываем меню в правом верхнем углу
                                    // области сообщений: первое видимое
                                    // сообщение — самое логичное, над ним
                                    // обычно и хотим Copy/Reply/Quote.
                                    let x = screen.chat_inner.right().saturating_sub(2);
                                    let y = screen.chat_inner.top();
                                    show_context_menu(x, y, app, area);
                                }
                            }
                            // Ctrl+F — поиск по буферу
                            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) && !app.search_active => {
                                app.search_active = true;
                                app.search_query.clear();
                                app.search_matches.clear();
                                app.search_match_pos = None;
                                app.rebuild_search_matches();
                            }
                            // Alt+Q — процитировать последнее сообщение
                            KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::ALT) => {
                                app.quote_last_message();
                            }
                            // Tab-completion
                            KeyCode::Tab if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.handle_tab(false);
                            }
                            KeyCode::Tab => {
                                app.handle_tab(true); // Shift+Tab
                            }
                            // Всё остальное → textarea
                            _ => {
                                app.tab_state = None;
                                app.input.input(key);
                                app.on_typed(&xmpp_cmd_tx);
                            }
                        }
                    }
                }
                Event::Paste(text) => {
                    if app.search_active {
                        // В режиме поиска текст вставки идёт в запрос
                        app.search_query.push_str(&text);
                        app.rebuild_search_matches();
                    } else {
                        app.tab_state = None;
                        app.input.insert_str(&text);
                        app.on_typed(&xmpp_cmd_tx);
                    }
                }
                Event::FocusGained => {
                    app.focused = true;
                    tracing::debug!("Focus gained");
                    // Возможно переотправить presence
                }
                Event::FocusLost => {
                    app.focused = false;
                    tracing::debug!("Focus lost");
                    // При потере фокуса → paused
                    if app.composing_sent {
                        app.composing_sent = false;
                        if let Some(target) = &app.current_target {
                            if let Ok(to) = target.parse::<Jid>() {
                                let groupchat = conversation_is_a_room(app, &to);
                                let _ = xmpp_cmd_tx.send(XmppCommand::SendChatState {
                                    to,
                                    state: "paused".into(),
                                    groupchat,
                                });
                            }
                        }
                    }
                }
                Event::Resize(_, _) => {
                    // Обрабатывается crossterm автоматически; принудительный redraw не нужен
                }
                Event::Mouse(m) => {
                    let area = terminal.get_frame().area();
                    handle_mouse(m, app, area);
                }
            }
        }

        // 5. Yield + signal check (единственный блокирующий await в цикле)
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(1)) => {}
            Some(name) = signals.recv() => {
                tracing::info!("{name} received, exiting");
                let _ = xmpp_cmd_tx.send(XmppCommand::Disconnect);
                should_quit = true;
            }
        }

        if should_quit || app.quit_requested {
            break;
        }
    }
    Ok(())
}

/// Прямоугольники экранной раскладки. Считает их одна функция — [`screen_layout`]
/// — которой пользуются и рендер, и хит-тест мыши. Раньше `handle_mouse` выводил
/// геометрию сам (`main_height - 2`, окно «из 200 строк», ростер без учёта
/// рамки) и промахивался: клик открывал не то сообщение либо не открывал ничего.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    /// Строка таб-бара; нулевой высоты, когда таб-бара нет.
    pub tab: Rect,
    /// Ростер вместе с рамкой.
    pub roster: Rect,
    /// Ростер за рамкой — строки контактов.
    pub roster_inner: Rect,
    /// Чат вместе с рамкой.
    pub chat: Rect,
    /// Чат за рамкой — строки сообщений.
    pub chat_inner: Rect,
    pub input: Rect,
    pub status: Rect,
}

/// Единственный источник геометрии: вертикаль таб-бар / основная область / ввод
/// / статус, внутри основной — горизонталь ростер / чат. Внутренность блока —
/// на строку и колонку внутрь от `Borders::ALL`.
pub fn screen_layout(area: Rect, tab_visible: bool, roster_width: u16, input_height: u16) -> Screen {
    let tab_height: u16 = if tab_visible { 1 } else { 0 };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(tab_height),
            Constraint::Min(1),
            Constraint::Length(input_height),
            Constraint::Length(STATUS_HEIGHT),
        ])
        .split(area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(roster_width), Constraint::Min(1)])
        .split(rows[1]);
    Screen {
        tab: rows[0],
        roster: cols[0],
        roster_inner: cols[0].inner(Margin::new(1, 1)),
        chat: cols[1],
        chat_inner: cols[1].inner(Margin::new(1, 1)),
        input: rows[2],
        status: rows[3],
    }
}

/// Принадлежит ли точка (колонка, строка) прямоугольнику. Обёртка потому, что у
/// `Rect::contains` в ratatui 0.30 аргумент `Position`, а координаты мыши приходят
/// двумя числами.
pub fn contains(rect: Rect, x: u16, y: u16) -> bool {
    rect.contains(Position { x, y })
}

/// Индекс сообщения под курсором мыши (координаты терминала). `None` — клик
/// мимо строк сообщений: по рамке, ростеру, таб-бару, полю ввода либо ниже
/// последнего сообщения, когда их меньше, чем строк в окне.
pub fn message_at_point(app: &App, screen: &Screen, x: u16, y: u16) -> Option<usize> {
    let inner = screen.chat_inner;
    if !contains(inner, x, y) {
        return None;
    }
    let buf = app.buffers.active();
    // Окно берётся из `Buffer::visible_window` — из того же места, откуда
    // рендер берёт строки: другая арифметика означала бы клик не в то
    // сообщение.
    let (start, end) = buf.visible_window(inner.height as usize);
    // Paragraph рисует окно сверху вниз: недобор строк — это пустота внизу, а
    // не сдвиг содержимого.
    let idx = start + usize::from(y - inner.top());
    (idx < end).then_some(idx)
}

/// Обработка событий мыши.
///
/// Размер терминала приходит параметром, а не вынимается из живого `Terminal`:
/// до 2026-12-09 функция держала `&Terminal<CrosstermBackend<Stdout>>` ради
/// единственного `terminal.size()`, и из-за этого разбором клика нельзя было
/// проверить ни одну ветку — тест обязан был либо поднимать настоящий терминал,
/// либо (что и делали существующие тесты) объявлять «это непроверяемо». Мышь —
/// тот же ввод, что и клавиатура, и живёт на тех же правилах.
pub fn handle_mouse(m: crossterm::event::MouseEvent, app: &mut App, area: Rect) {
    // Если мышь отключена в конфиге — игнорируем
    if !app.ui.mouse.enabled {
        return;
    }

    let screen = screen_layout(area, app.tab_visible(), app.roster_width(), app.input_height(area.height));
    let scroll_lines = app.ui.mouse.scroll_lines.max(1) as usize;

    // Если контекстное меню открыто — обрабатываем клики по нему
    if app.context_menu.visible {
        handle_context_menu_click(m, app, area);
        return;
    }

    // Таб-бар: одна строка наверху, если он видим
    if screen.tab.height > 0 && m.row < screen.tab.bottom() {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(buf_idx) = tab_buffer_at(app, m.column, area.width) {
                    app.activate_buffer(buf_idx);
                }
            }
            MouseEventKind::ScrollDown => {
                app.exit_search();
                app.buffers.next(false);
                app.current_target = app.buffers.active().jid.clone();
            }
            MouseEventKind::ScrollUp => {
                app.exit_search();
                app.buffers.prev(false);
                app.current_target = app.buffers.active().jid.clone();
            }
            _ => {}
        }
        return;
    }

    // События в основной области (ростер + чат)
    let in_roster = contains(screen.roster, m.column, m.row);
    let in_chat = contains(screen.chat, m.column, m.row);
    if in_roster || in_chat {
        match m.kind {
            // Левый клик по ростеру → открыть разговор с контактом. Пункты List
            // начинаются за верхней рамкой, а не с первой строки области.
            MouseEventKind::Down(MouseButton::Left) if in_roster => {
                let inner = screen.roster_inner;
                if contains(inner, m.column, m.row) {
                    let idx = app.roster_offset + usize::from(m.row - inner.top());
                    // Ищем контакт в сгруппированном списке: пропускаем заголовки групп.
                    let (_, roster_idx) = build_grouped_roster(app);
                    if let Some(Some(key)) = roster_idx.get(idx) {
                        if let Some(entry) = app.roster.get(key.as_str()) {
                            let jid = entry.jid.clone();
                            let buf_idx = app.buffers.get_or_create_chat(&jid);
                            app.activate_buffer(buf_idx);
                            active_chat_log_mut(app).push(format!("→ Target set to {jid}"));
                            app.roster_selected = idx;
                        }
                    }
                }
            }
            // Левый клик по чату → открыть URL или сделать JID таргетом
            MouseEventKind::Down(MouseButton::Left) if in_chat => {
                if let Some(idx) = message_at_point(app, &screen, m.column, m.row) {
                    let col = usize::from(m.column - screen.chat_inner.x);
                    handle_chat_click(idx, col, app);
                }
            }
            // Правый клик → контекстное меню
            MouseEventKind::Down(MouseButton::Right) if app.ui.mouse.right_click_menu => {
                show_context_menu(m.column, m.row, app, area);
            }
            // Скролл в области чата
            k @ (MouseEventKind::ScrollDown | MouseEventKind::ScrollUp) if in_chat => {
                if let Some(delta) = chat_scroll_delta(k, scroll_lines) {
                    scroll_chat(app, &screen, delta);
                    if k == MouseEventKind::ScrollUp {
                        app.try_auto_load_more(Some(screen.chat_inner.height as usize));
                    }
                }
            }
            // Скролл в ростере
            MouseEventKind::ScrollDown if in_roster => {
                let total = build_grouped_roster(app).0.len();
                let roster_height = screen.roster_inner.height.saturating_sub(3).max(1) as usize;
                let max_offset = total.saturating_sub(roster_height);
                if app.roster_offset < max_offset {
                    app.roster_offset = usize::min(app.roster_offset + scroll_lines, max_offset);
                }
            }
            MouseEventKind::ScrollUp if in_roster => {
                app.roster_offset = app.roster_offset.saturating_sub(scroll_lines);
            }
            _ => {}
        }
        return;
    }

    // Клик по строке ввода (input area). Левый клик здесь намеренно ничего не
    // делает — и не по той причине, которая была написана на его месте
    // («tui-textarea не поддерживает установку позиции по клику»): позицию
    // виджет ставит, для этого есть `CursorMove::Jump`, и `place_cursor_after`
    // им пользуется. Не хватает обратного преобразования «клетка экрана →
    // символ»: `rendered_cursor_position` считает только вперёд, а заворот
    // длинной строки и горизонтальную прокрутку виджет держит при себе, наружу
    // отдавая из мерок только `measure` — число строк. Ставить каретку по
    // колонке клика наугад значило бы ставить её не туда, куда смотрел человек.
    if contains(screen.input, m.column, m.row) {
        match m.kind {
            MouseEventKind::Down(MouseButton::Right) if app.ui.mouse.right_click_menu => {
                show_context_menu(m.column, m.row, app, area);
            }
            _ => {}
        }
    }
}

/// Разделитель вкладок. Рендер и хит-тест обязаны брать его отсюда: ширина
/// разделителя входит в расчёт координат клика.
pub const TAB_SEP: &str = " │ ";

/// Индикатор обрезанного края: `…` слева и/или справа значит, что там остались
/// вкладки, не попавшие в окно ([`tab_window`]).
pub const TAB_EDGE: &str = "…";

/// Ниже четырёх колонок заголовок превращается в «пр..», то есть перестает быть
/// заголовком. Лучше показать меньше вкладок, но читаемо, чем все — и вслепую.
pub const TAB_MIN_TITLE: usize = 4;

/// Сколько колонок допустимо на одну вкладку таб-бара при ширине `width` и `count` вкладках.
pub fn tab_max_title(width: u16, count: usize) -> usize {
    ((width.saturating_sub(4).max(5) as usize) / count.max(1)).max(TAB_MIN_TITLE)
}

/// Обрезать строку по символам, а не по байтам: срез `&s[..n]` внутри многобайтового
/// UTF-8 (кириллица в заголовке Search-буфера, эмодзи в MUC-нике) паникует.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    if max <= 2 {
        return ".".repeat(max);
    }
    let head: String = s.chars().take(max - 2).collect();
    format!("{head}..")
}

/// Подпись вкладки: префикс активности + символ типа + обрезанный заголовок + счётчик
/// непрочитанного. Рендер и обработка клика обязаны строить текст одной функцией, иначе
/// координата клика разъезжается с нарисованным. Ширина — экранные колонки
/// (`Span::width`), а не байты: « │ » занимает 3 байта и одну колонку.
pub fn tab_label(buf: &crate::buffer::Buffer, active: bool, max_title: usize) -> (String, usize) {
    let prefix = if active { "▸ " } else { "  " };
    let kind = match buf.kind {
        crate::buffer::BufferKind::Chat => "",
        crate::buffer::BufferKind::Muc => "#",
        crate::buffer::BufferKind::Roster => "☰",
        crate::buffer::BufferKind::Status => "ℹ",
        crate::buffer::BufferKind::Debug => "⚙",
        crate::buffer::BufferKind::Search => "🔍",
        crate::buffer::BufferKind::Bookmarks => "📑",
    };
    let unread = if buf.unread > 0 { format!(" ({})", buf.unread) } else { String::new() };
    let label = format!("{prefix}{kind}{}{unread}", truncate_chars(&buf.title, max_title));
    let len = Span::raw(label.as_str()).width();
    (label, len)
}

/// Ширины всех вкладок при данной `max_title` — одна раскладка на рендер и на клик.
pub fn tab_widths(app: &App, max_title: usize) -> Vec<usize> {
    app.buffers
        .tab_items()
        .enumerate()
        .map(|(i, buf)| tab_label(buf, i == app.buffers.active, max_title).1)
        .collect()
}

/// Какой непрерывный отрезок вкладок `[first, last)` влезет в `width` колонок так,
/// чтобы вкладка `active` гарантированно осталась видимой.
///
/// Вкладки строятся слева направо с нулевой колонки, поэтому при переполнении всё,
/// что не влезло, уезжало за правый край — вместе с активным буфером, когда вкладок
/// много. Здесь переполнение превращается в окно: активная вкладка в нём всегда,
/// свободные колонки сначала добираются вправо (новые буферы правее), затем влево.
/// Обрезанные края помечаются [`TAB_EDGE`].
pub fn tab_window(widths: &[usize], active: usize, width: usize) -> (usize, usize) {
    let count = widths.len();
    if count == 0 {
        return (0, 0);
    }
    let sep = Span::raw(TAB_SEP).width();
    let edge = Span::raw(TAB_EDGE).width();
    let total = widths.iter().sum::<usize>() + sep * count.saturating_sub(1);
    if total <= width {
        return (0, count);
    }
    let active = active.min(count - 1);
    // Маркер ставится только на обрезанном крае, а заранее известно лишь то, что окно
    // содержит активную вкладку: резервируем блок « │ …» на каждый край, где скрытая
    // вкладка вообще возможна. Итоговая строка за `width` не вылезет никогда.
    let mut possible_edges = usize::from(active > 0) + usize::from(active + 1 < count);
    let mut avail = width.saturating_sub((sep + edge) * possible_edges);
    let mut first = active;
    let mut last = active + 1;
    let mut used = widths[active];
    loop {
        let mut grew = false;
        if last < count && used + sep + widths[last] <= avail {
            used += sep + widths[last];
            last += 1;
            grew = true;
        }
        if first > 0 && used + sep + widths[first - 1] <= avail {
            used += sep + widths[first - 1];
            first -= 1;
            grew = true;
        }
        if !grew {
            break;
        }
        // Резерв консервативный: если окно упёрлось в один из краёв списка, маркер
        // с той стороны не нужен и освободившуюся колонку отдаём следующей вкладке.
        let live_edges = usize::from(first > 0) + usize::from(last < count);
        if live_edges < possible_edges {
            possible_edges = live_edges;
            avail = width.saturating_sub((sep + edge) * possible_edges);
        }
    }
    (first, last)
}

/// Окно таб-бара для текущего состояния: его рисует [`ui`], по нему же кликает
/// [`tab_buffer_at`]. Два разных окна означали бы клик не в ту вкладку.
pub fn tab_visible_range(app: &App, term_cols: u16) -> (usize, usize) {
    let max_title = tab_max_title(term_cols, app.buffers.len());
    tab_window(&tab_widths(app, max_title), app.buffers.active, term_cols as usize)
}

/// Определить индекс буфера по позиции в tab bar.
pub fn tab_buffer_at(app: &App, col: u16, term_cols: u16) -> Option<usize> {
    let (first, last) = tab_visible_range(app, term_cols);
    if first >= last {
        return None;
    }
    let max_title = tab_max_title(term_cols, app.buffers.len());
    let sep = Span::raw(TAB_SEP).width();
    let edge = Span::raw(TAB_EDGE).width();
    let col = col as usize;
    let mut x = if first > 0 { sep + edge } else { 0 };
    for (i, buf) in app.buffers.tab_items().enumerate().skip(first).take(last - first) {
        if i > first {
            x += sep;
        }
        let width = tab_label(buf, i == app.buffers.active, max_title).1;
        if col >= x && col < x + width {
            return Some(i);
        }
        x += width;
    }
    None
}

/// Обработать клик по строке чата: открыть URL или сделать JID таргетом.
/// `msg_idx` — сообщение из [`message_at_point`], `col` — колонка **внутри**
/// области чата (0 = первая колонка текста, рамка не считается).
pub fn handle_chat_click(msg_idx: usize, col: usize, app: &mut App) {
    let Some(line) = active_chat_log(app).get(msg_idx).cloned() else {
        return;
    };

    // Ищем URL в строке
    if let Some(url) = find_url_in_line(&line, col) {
        if let Err(e) = open_url(&url, &app.ui.mouse.url_open_cmd) {
            active_chat_log_mut(app).push(format!("⚠ {e}"));
        }
        return;
    }
    // Ищем JID в строке
    if let Some(jid) = find_jid_in_line(&line, col) {
        app.current_target = Some(jid.clone());
        active_chat_log_mut(app).push(format!("→ Target set to {jid}"));
    }
}

/// Слова строки вместе с положением **в колоноках терминала**:
/// `(стартовая колонка, ширина в колонках, слово)`. Здесь сходятся три системы
/// координат: мышь приходит колонками, `str` режется по байтам, а
/// `TextArea::cursor()` считает символы. Сравнивать колонку мыши с байтовым
/// смещением слова — значит промахиваться мимо любой кириллицы перед ссылкой.
///
/// Разделитель считаем одноколоночным: строки журнала собраны `format!` из
/// одиночных пробелов, табуляции в них нет.
pub fn words_in_cells(line: &str) -> Vec<(usize, usize, &str)> {
    let mut words = Vec::new();
    let mut col = 0usize;
    for chunk in line.split_inclusive(char::is_whitespace) {
        let word = chunk.trim_end();
        let width = Span::raw(word).width();
        if !word.is_empty() && width > 0 {
            words.push((col, width, word));
        }
        col += width + (chunk.chars().count() - word.chars().count());
    }
    words
}

/// Найти URL в строке по колонке курсора мыши (колонки терминала, отсчёт от
/// начала строки сообщения).
pub fn find_url_in_line(line: &str, col: usize) -> Option<String> {
    words_in_cells(line)
        .into_iter()
        .find(|(start, width, word)| {
            (word.starts_with("http://")
                || word.starts_with("https://")
                || word.starts_with("xmpp:"))
                && col >= *start
                && col < *start + *width
        })
        .map(|(_, _, word)| word.to_string())
}

/// Найти JID в строке по колонке курсора мыши (колонки терминала).
pub fn find_jid_in_line(line: &str, col: usize) -> Option<String> {
    words_in_cells(line)
        .into_iter()
        .find(|(start, width, word)| {
            word.contains('@') && !word.starts_with("http") && col >= *start && col < *start + *width
        })
        // Слово берётся из напечатанной строки, а там JID стоит в префиксе
        // сообщения — то есть в угловых скобках (`<friend@host>`) и с пунктуацией
        // рядом. Без снятия обрамления «Reply» сделал бы адресатом значение,
        // которое парсер станций отвергает, и сообщение не ушло бы никуда.
        .map(|(_, _, word)| word.trim_matches(|c| matches!(c, '<' | '>' | ',' | '.' | ':' | ';' | ')')))
        .filter(|word| is_addressable(word))
        .map(|word| word.to_string())
}

/// Годится ли это значение как получатель: только настоящий JID. Ссылка под
/// курсором адресатом быть не может — станза на «https://…» отвалилась бы на
/// парсинге JID, а адресат тем временем сменился бы молча.
pub fn is_addressable(target: &str) -> bool {
    jid_rejection(target).is_none()
}

/// Причина, по которой строка не является адресом, либо `None`. Отказ без
/// причины заставил бы человека гадать, что именно не так в написанном JID.
pub fn jid_rejection(target: &str) -> Option<String> {
    target.parse::<Jid>().err().map(|e| e.to_string())
}

/// Канонический голой JID: `Jid` приводит адрес к нижнему регистру
/// (`Room@Conf.Test` → `room@conf.test`). Именовать так адрес обязано и
/// вкладку, и список участников, и `current_target`, и уходящую на сервер
/// станцию: события `xmpp.rs` выдаёт уже нормализованными
/// (`from.to_bare()`), так что ключ, взятый из напечатанной строки, с
/// ключом события расходится.
pub fn canonical_bare_jid(raw: &str) -> Result<String, String> {
    match raw.parse::<Jid>() {
        Ok(jid) => Ok(jid.to_bare().to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// Текст строки лога без метки времени (`[чч:мм] `): «Quote» обязан цитировать
/// сообщение, а не служебный префикс отрисовки.
pub fn line_text(line: &str) -> &str {
    // Метка — ровно 8 байт и только ASCII («[», «чч:мм», «]», пробел), так что
    // срез по байтовому индексу за ней попадает в начало символа.
    match line.as_bytes() {
        [b'[', _, _, _, _, _, b']', b' ', ..] => &line[8..],
        _ => line,
    }
}

/// Аргументы командной строки для открытия URL: `{url}` в `cmd` заменяется
/// ссылкой; нет плейсхолдера — URL дописывается последним аргументом (чтобы
/// `["firefox", "--private-window"]` открывал ссылку, а не молча её терял).
/// Пустой или отсутствующий `cmd` — системный дефолт.
pub fn url_open_args(url: &str, cmd: &[String]) -> (String, Vec<String>) {
    if cmd.first().is_none_or(|p| p.is_empty()) {
        let prog = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        return (prog.to_string(), vec![url.to_string()]);
    }
    let append_url = !cmd.iter().any(|a| a.contains("{url}"));
    let mut args: Vec<String> = cmd[1..].iter().map(|a| a.replace("{url}", url)).collect();
    if append_url {
        args.push(url.to_string());
    }
    (cmd[0].clone(), args)
}

/// Открыть URL: `ui.mouse.url_open_cmd` (argv, `{url}` → ссылка), иначе
/// `xdg-open` (Linux и прочее) / `open` (macOS). Ошибка запуска отдаётся
/// наружу — вызывающий пишет её в лог чата.
pub fn open_url(url: &str, cmd: &[String]) -> Result<(), String> {
    let (program, args) = url_open_args(url, cmd);
    StdCommand::new(&program)
        .args(&args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Cannot open {url} with `{program}`: {e}"))
}

/// Ширина контекстного меню. Одна константа на рендер и хит-тест: рендер рисовал
/// 22 колонки, хит-тест принимал 20, и клик по правому краю закрывал меню вместо
/// выбора пункта.
pub const MENU_WIDTH: u16 = 22;

/// Прямоугольник меню в экранных координатах: его рисует `render_context_menu`
/// и по нему же попадает хит-тест. Прижат к краю экрана, а не улетает за него.
pub fn menu_rect(menu: &ContextMenu, screen: Rect) -> Rect {
    let height = menu.items.len() as u16 + 2; // рамка сверху и снизу
    Rect {
        x: menu.x.min(screen.width.saturating_sub(MENU_WIDTH)),
        y: menu.y.min(screen.height.saturating_sub(height)),
        width: MENU_WIDTH,
        height,
    }
}

/// Показать контекстное меню в позиции (x, y) — координаты терминала. Границу
/// экрана накладывается [`menu_rect`], а не здесь: иначе рендер и хит-тест
/// разошлись бы по x (здесь сидела константа 58 вместо реальной ширины).
pub fn show_context_menu(x: u16, y: u16, app: &mut App, screen: Rect) {
    app.context_menu.visible = true;
    app.context_menu.x = x;
    app.context_menu.y = y;
    app.context_menu.selected = 0;
    app.context_menu.items = vec![
        MenuItem { label: "Copy text", action: MenuAction::CopyFormatted },
        MenuItem { label: "Copy raw", action: MenuAction::CopyRaw },
        MenuItem { label: "Reply", action: MenuAction::Reply },
        MenuItem { label: "Quote", action: MenuAction::Quote },
        MenuItem { label: "Open in Browser", action: MenuAction::OpenUrl },
    ];
    // Таргет («Copy»/«Reply»/«Open in Browser») — только то, что под курсором
    // сейчас: иначе адрес кочевал из открытого меню в открытое.
    app.context_menu.target = None;
    app.context_menu.line = None;
    let layout = screen_layout(screen, app.tab_visible(), app.roster_width(), app.input_height(screen.height));
    let Some(idx) = message_at_point(app, &layout, x, y) else {
        return;
    };
    let col = usize::from(x.saturating_sub(layout.chat_inner.x));
    let Some(line) = active_chat_log(app).get(idx).cloned() else {
        return;
    };
    if let Some(url) = find_url_in_line(&line, col) {
        app.context_menu.target = Some(url);
    } else if let Some(jid) = find_jid_in_line(&line, col) {
        app.context_menu.target = Some(jid);
    }
    // Клик по сообщению запоминает и сам текст: «Quote»/«Copy» работают на любом
    // сообщении, а не только на том, где под курсором оказался JID или ссылка.
    app.context_menu.line = Some(line_text(&line).to_string());
}

/// Обработать клик при открытом контекстном меню. `screen` — размер экрана:
/// меню прижимается к его краю, и хит-тест обязан брать тот же прямоугольник,
/// что и рендер.
pub fn handle_context_menu_click(m: crossterm::event::MouseEvent, app: &mut App, screen: Rect) {
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let rect = menu_rect(&app.context_menu, screen);
            // Пункты лежат за рамкой. Раньше индекс считался как `row - y - 1`
            // без проверки: клик по верхней рамке уходил в переполнение u16
            // (panic в debug-сборке, мусорный индекс в release).
            let inner = rect.inner(Margin::new(1, 1));
            if contains(inner, m.column, m.row) {
                let item_idx = usize::from(m.row - inner.top());
                let action = app.context_menu.items.get(item_idx).map(|it| it.action);
                app.context_menu.visible = false;
                if let Some(action) = action {
                    execute_menu_action(action, app);
                }
            } else {
                // Клик вне меню — закрыть
                app.context_menu.visible = false;
            }
        }
        MouseEventKind::Down(MouseButton::Right) => {
            app.context_menu.visible = false;
        }
        _ => {}
    }
}

/// Выполнить действие контекстного меню.
pub fn execute_menu_action(action: MenuAction, app: &mut App) {
    match action {
        MenuAction::CopyFormatted => {
            let payload = app
                .context_menu
                .target
                .clone()
                .or_else(|| app.context_menu.line.clone());
            if let Some(text) = payload {
                let cleaned = strip_markdown(&text);
                copy_to_clipboard(&cleaned);
            }
        }
        MenuAction::CopyRaw => {
            let payload = app
                .context_menu
                .target
                .clone()
                .or_else(|| app.context_menu.line.clone());
            if let Some(text) = payload {
                copy_to_clipboard(&text);
            }
        }
        MenuAction::Reply => {
            // Адресатом становится только JID. Ссылка под курсором не имеет права
            // молча менять получателя: станза на «https://…» отвалилась бы на
            // парсинге JID, а пользователь продолжил бы писать не туда.
            let target = app.context_menu.target.clone();
            match target.as_deref() {
                Some(target) if is_addressable(target) => {
                    app.current_target = Some(target.to_string());
                    active_chat_log_mut(app).push(format!("→ Reply to {target}"));
                }
                // Таргет есть, но это не JID (ссылка, домен с мусором — что
                // угодно) — отказываем вслух, адресат остаётся прежним.
                Some(_) => active_chat_log_mut(app)
                    .push("ℹ Not a JID under the cursor — recipient unchanged".into()),
                None => active_chat_log_mut(app)
                    .push("ℹ No recipient under the cursor — recipient unchanged".into()),
            }
        }
        MenuAction::Quote => {
            // Цитируется кликнутая строка; JID/URL под курсором — только когда
            // кликнуть по тексту не удалось (меню открыто на пустом месте).
            let quoted = app
                .context_menu
                .line
                .clone()
                .or_else(|| app.context_menu.target.clone());
            match quoted {
                Some(text) => {
                    app.input.insert_str(format!("> {text}"));
                }
                None => active_chat_log_mut(app)
                    .push("ℹ Nothing to quote — clicked outside a message".into()),
            }
        }
        MenuAction::OpenUrl => {
            let url = app.context_menu.target.clone();
            if let Some(url) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                if let Err(e) = open_url(&url, &app.ui.mouse.url_open_cmd) {
                    active_chat_log_mut(app).push(format!("⚠ {e}"));
                }
            } else {
                // Ссылки под курсором нет — отказ вслух: меню обещает пункт, и
                // молча не сделать ничего пользователь замечает не сразу.
                active_chat_log_mut(app)
                    .push("ℹ No link under the cursor — nothing to open".into());
            }
        }
    }
}

/// Отрисовать контекстное меню как popup-виджет.
pub fn render_context_menu(frame: &mut ratatui::Frame, app: &App) {
    let menu = &app.context_menu;
    // Геометрия — из menu_rect: тот же прямоугольник меряет хит-тест клика.
    let area = menu_rect(menu, frame.area());

    // Затемнение фона (Clear + полупрозрачный виджет)
    frame.render_widget(Clear, area);

    let items: Vec<ListItem> = menu.items.iter().enumerate()
        .map(|(i, item)| {
            let prefix = if i == menu.selected { "▸ " } else { "  " };
            // Выбран пункт или нет — решаем сами (List тут без собственного selection),
            // поэтому цвет вешаем на пункт, а не на highlight_style пустого списка.
            let style = if i == menu.selected {
                Style::default().fg(app.theme.menu_highlight)
            } else {
                Style::default().fg(app.theme.menu_item)
            };
            ListItem::new(format!("{}{}", prefix, item.label)).style(style)
        })
        .collect();

    let list = List::new(items)
        .block(Block::default()
            .title(" Actions ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(app.theme.menu_border)));

    frame.render_widget(list, area);
}

pub fn active_chat_log(app: &App) -> &[String] {
    &app.buffers.active().messages
}

pub fn active_chat_log_mut(app: &mut App) -> &mut Vec<String> {
    &mut app.buffers.active_mut().messages
}

pub fn active_scroll(app: &App) -> usize {
    app.buffers.active().scroll
}

/// Раскладка текущего терминала — нужна клавиатурной прокрутке, чтобы резать
/// ход по той же высоте окна, что видит рендер.
pub fn app_screen(
    terminal: &Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &App,
) -> Option<Screen> {
    let size = terminal.size().ok()?;
    let area = Rect::new(0, 0, size.width, size.height);
    Some(screen_layout(area, app.tab_visible(), app.roster_width(), app.input_height(area.height)))
}

/// Знак прокрутки чата от события колеса мыши.
///
/// `scroll` чата — смещение **от нового конца**, а `roster_offset` ростера —
/// смещение от начала, поэтому знак для того же жеста обратный. Раньше чат
/// его не инвертировал: колесо вниз опускало чат в историю, поднимая при этом
/// ростер, — один жест в двух панелях одного экрана двигал содержимое в
/// разные стороны.
pub fn chat_scroll_delta(kind: MouseEventKind, lines: usize) -> Option<isize> {
    match kind {
        MouseEventKind::ScrollUp => Some(lines as isize),
        MouseEventKind::ScrollDown => Some(-(lines as isize)),
        _ => None,
    }
}

/// Сдвиг окна чата на `lines` строк: плюс — в историю, минус — к новым.
///
/// Ограничители с обеих сторон: ниже нового конца и выше первого сообщения
/// хода нет. Без верхнего `PageUp` уводил `scroll` за начало, окно
/// съезжало в пустоту и чат рисовался чистым экраном.
///
/// Окно ставит [`Buffer::set_scroll`], а не пишет в поле: счётчик непрочитанного
/// определён как «строки ниже окна», и окно, вернувшееся к новому концу, не
/// имеет права его носить.
pub fn scroll_chat(app: &mut App, screen: &Screen, lines: isize) {
    let height = screen.chat_inner.height as usize;
    let max_offset = active_chat_log(app).len().saturating_sub(height);
    let next = (active_scroll(app) as isize + lines).clamp(0, max_offset as isize);
    app.buffers.active_mut().set_scroll(next as usize);
}

/// Маркер строки, приехавшей из архива (MAM) или из carbon: часы перед временем
/// отправки. Его пишут `IncomingMessage` / `OwnMessage`, его же узнаёт
/// `is_own_chat_line` — менять надо в одном месте.
pub const BACKFILL_MARK: &str = "🕰️ ";

/// Время в начале строки чата: (`[HH:MM]` или более длинная метка, остаток)
/// или пустое время, если строка служебная (`✓ Connected as …`, `xmpp-tui v0.1.0`).
/// Ищет первый `]` — так поддерживаются метки переменной длины.
pub fn split_timestamp(msg: &str) -> (&str, &str) {
    let b = msg.as_bytes();
    if b.first() != Some(&b'[') {
        return ("", msg);
    }
    // Ищем закрывающую скобку
    if let Some(close) = b.iter().position(|&c| c == b']') {
        let rest_start = close + 1; // оставляем символ после `]` как есть (обычно пробел)
        (&msg[..rest_start], &msg[rest_start..])
    } else {
        ("", msg)
    }
}

/// Своя ли реплика. Локальное эхо и собственное сообщение из carbon/MAM пишут
/// `<me>` сразу за временем (архивное — через `BACKFILL_MARK`), а чужая строка
/// начинается с тега комнаты или `<собеседник>`. Поэтому участник комнаты с
/// ником `me` своей строкой не считается.
pub fn is_own_chat_line(body: &str) -> bool {
    let body = body.trim_start();
    let body = body.strip_prefix(BACKFILL_MARK).unwrap_or(body);
    body.starts_with("<me>")
}

/// Извлечь (bare_jid, body) из форматированной строки буфера.
/// Используется для дедупа MAM/SQLite/carbon при вставке.
pub fn line_to_message_key(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    let line = line.strip_prefix(BACKFILL_MARK).unwrap_or(line);
    if let Some(rest) = line.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let after_bracket = &rest[close + 1..];
            if let Some(open_angle) = after_bracket.find('<') {
                if let Some(close_angle) = after_bracket.find('>') {
                    if close_angle > open_angle {
                        let sender = &after_bracket[open_angle + 1..close_angle];
                        let bare = bare_key(sender);
                        let body = after_bracket[close_angle + 2..].to_string();
                        return Some((bare, body));
                    }
                }
            }
        }
    }
    None
}

/// Разобрать строку сообщения на Spans: время, текст (свой или собеседника) и
/// URL своим стилем. Без цвета здесь оставался только `Span::raw`, у которого
/// цвета нет по определению — то есть чат печатался цветом терминала и палитра
/// `/theme` до текста переписки не доходила.

/// Разобрать инлайн-маркдаун в стилизованные Spans.
///
/// Поддерживает:
/// - `**bold**` / `__bold__` → BOLD
/// - `*italic*` / `_italic_` → ITALIC
/// - `` `code` `` → code_style
/// - `[text](url)` → url_style
/// - голые http:// https:// xmpp: → url_style
pub fn parse_inline_md(text: &str, body_style: Style, code_style: Style, url_style: Style) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::new();
    let mut chars = text.chars().peekable();

    let mut flush = |plain: &mut String, spans: &mut Vec<Span<'static>>, style: Style| {
        if !plain.is_empty() {
            spans.push(Span::styled(std::mem::take(plain), style));
        }
    };

    while let Some(ch) = chars.next() {
        match ch {
            // **bold** / *italic*
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    flush(&mut plain, &mut spans, body_style);
                    let mut content = String::new();
                    loop {
                        match chars.next() {
                            Some('*') if chars.peek() == Some(&'*') => { chars.next(); break; }
                            Some(c) => content.push(c),
                            None => { spans.push(Span::styled("****".to_string(), body_style)); content.clear(); break; }
                        }
                    }
                    if !content.is_empty() {
                        spans.push(Span::styled(content, body_style.add_modifier(Modifier::BOLD)));
                    }
                } else {
                    flush(&mut plain, &mut spans, body_style);
                    let mut content = String::new();
                    loop {
                        match chars.next() {
                            Some('*') => break,
                            Some(c) => content.push(c),
                            None => { spans.push(Span::styled("*".to_string(), body_style)); content.clear(); break; }
                        }
                    }
                    if !content.is_empty() {
                        spans.push(Span::styled(content, body_style.add_modifier(Modifier::ITALIC)));
                    }
                }
            }
            // `code`
            '`' => {
                flush(&mut plain, &mut spans, body_style);
                let mut content = String::new();
                loop {
                    match chars.next() {
                        Some('`') => break,
                        Some(c) => content.push(c),
                        None => { spans.push(Span::styled("`".to_string(), body_style)); content.clear(); break; }
                    }
                }
                if !content.is_empty() {
                    spans.push(Span::styled(content, code_style));
                }
            }
            // [text](url)
            '[' => {
                flush(&mut plain, &mut spans, body_style);
                let mut link_text = String::new();
                loop {
                    match chars.next() {
                        Some(']') => break,
                        Some(c) => link_text.push(c),
                        None => { spans.push(Span::styled(format!("[{link_text}"), body_style)); link_text.clear(); break; }
                    }
                }
                if chars.peek() == Some(&'(') {
                    chars.next();
                    let mut url = String::new();
                    loop {
                        match chars.next() {
                            Some(')') => break,
                            Some(c) => url.push(c),
                            None => break,
                        }
                    }
                    if !link_text.is_empty() && !url.is_empty() {
                        spans.push(Span::styled(link_text, url_style));
                    } else {
                        spans.push(Span::styled(format!("[{link_text}]({url})"), body_style));
                    }
                } else {
                    spans.push(Span::styled(format!("[{link_text}]"), body_style));
                }
            }
            // голый URL или слово на h/x
            'h' | 'x' => {
                let mut accum = String::from(ch);
                let saved = chars.clone();
                loop {
                    match chars.peek() {
                        Some(&c) if !c.is_whitespace() && c != ']' && c != ')' => { accum.push(c); chars.next(); }
                        _ => break,
                    }
                }
                if accum.starts_with("http://") || accum.starts_with("https://") || accum.starts_with("xmpp:") {
                    flush(&mut plain, &mut spans, body_style);
                    spans.push(Span::styled(accum, url_style));
                } else {
                    chars = saved;
                    plain.push(ch);
                }
            }
            // _italic_
            '_' => {
                flush(&mut plain, &mut spans, body_style);
                let mut content = String::new();
                loop {
                    match chars.next() {
                        Some('_') => break,
                        Some(c) => content.push(c),
                        None => { spans.push(Span::styled("_".to_string(), body_style)); content.clear(); break; }
                    }
                }
                if !content.is_empty() {
                    spans.push(Span::styled(content, body_style.add_modifier(Modifier::ITALIC)));
                }
            }
            other => {
                plain.push(other);
            }
        }
    }

    flush(&mut plain, &mut spans, body_style);
    spans
}

/// Удалить разметку Markdown из строки, оставив чистый текст.
/// Работает для подмножества, поддерживаемого `parse_inline_md`:
/// **bold**, *italic*, _italic_, `code`, [text](url), голые URL.
pub fn strip_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next(); // **
                    loop {
                        match chars.next() {
                            Some('*') if chars.peek() == Some(&'*') => { chars.next(); break; }
                            Some(c) => out.push(c),
                            None => break,
                        }
                    }
                } else {
                    loop {
                        match chars.next() {
                            Some('*') => break,
                            Some(c) => out.push(c),
                            None => break,
                        }
                    }
                }
            }
            '`' => {
                loop {
                    match chars.next() {
                        Some('`') => break,
                        Some(c) => out.push(c),
                        None => break,
                    }
                }
            }
            '[' => {
                let mut link_text = String::new();
                let mut found_close = false;
                loop {
                    match chars.next() {
                        Some(']') => { found_close = true; break; }
                        Some(c) => link_text.push(c),
                        None => { out.push('['); out.push_str(&link_text); link_text.clear(); break; }
                    }
                }
                if found_close && chars.peek() == Some(&'(') {
                    chars.next(); // (
                    let mut url = String::new();
                    loop {
                        match chars.next() {
                            Some(')') => break,
                            Some(c) => url.push(c),
                            None => break,
                        }
                    }
                    if !link_text.is_empty() && !url.is_empty() {
                        out.push_str(&link_text);
                    } else {
                        out.push('[');
                        out.push_str(&link_text);
                        out.push(']');
                        out.push('(');
                        out.push_str(&url);
                        out.push(')');
                    }
                } else if found_close {
                    out.push('[');
                    out.push_str(&link_text);
                    out.push(']');
                }
            }
            '_' => {
                loop {
                    match chars.next() {
                        Some('_') => break,
                        Some(c) => out.push(c),
                        None => break,
                    }
                }
            }
            _ => out.push(ch),
        }
    }

    out
}

/// Скопировать текст в буфер обмена через OSC 52 (crossterm).
/// Работает в tmux, screen, SSH, большинстве современных терминалов.
pub fn copy_to_clipboard(text: &str) {
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::clipboard::CopyToClipboard::to_clipboard_from(text.to_string())
    );
}

#[cfg(test)]
mod tests_strip_markdown {
    use super::*;

    #[test]
    fn test_strip_markdown_bold_italic() {
        assert_eq!(strip_markdown("**bold**"), "bold");
        assert_eq!(strip_markdown("*italic*"), "italic");
        assert_eq!(strip_markdown("_italic_"), "italic");
        assert_eq!(strip_markdown("**b** and *i* and _i_"), "b and i and i");
    }

    #[test]
    fn test_strip_markdown_code() {
        assert_eq!(strip_markdown("`code`"), "code");
        assert_eq!(strip_markdown("before `code` after"), "before code after");
    }

    #[test]
    fn test_strip_markdown_link() {
        assert_eq!(strip_markdown("[text](https://example.org)"), "text");
        assert_eq!(strip_markdown("see [docs](https://docs.rs) here"), "see docs here");
    }

    #[test]
    fn test_strip_markdown_bare_url() {
        assert_eq!(strip_markdown("https://example.org"), "https://example.org");
        assert_eq!(strip_markdown("visit https://example.org now"), "visit https://example.org now");
    }

    #[test]
    fn test_strip_markdown_unclosed_markers() {
        // Unclosed ** — keep content as-is
        let r = strip_markdown("**unclosed");
        assert_eq!(r, "unclosed", "unclosed ** should still strip");
        // Unclosed *
        let r = strip_markdown("*unclosed");
        assert_eq!(r, "unclosed");
        // Unclosed `
        let r = strip_markdown("`unclosed");
        assert_eq!(r, "unclosed");
        // Unclosed [
        let r = strip_markdown("[unclosed");
        assert_eq!(r, "[unclosed", "unclosed [ keeps the bracket");
    }

    #[test]
    fn test_strip_markdown_mixed() {
        let input = "**bold** and `code` and [link](https://x.com) and *italic*";
        assert_eq!(strip_markdown(input), "bold and code and link and italic");
    }

    #[test]
    fn test_strip_markdown_empty() {
        assert_eq!(strip_markdown(""), "");
        assert_eq!(strip_markdown("no markup"), "no markup");
    }
}

/// Разобрать сообщение в стилизованные строки (Line) для рендера в чате.
/// Поддерживает Markdown (bold, italic, code, ссылки, URL) и fenced code blocks.
pub fn make_message_line(msg: &str, theme: &Theme) -> Vec<Line<'static>> {
    let url_style = theme.url_style();
    let (time, body) = split_timestamp(msg);
    let body_style = Style::default().fg(if is_own_chat_line(body) {
        theme.chat_self
    } else {
        theme.chat_other
    });

    // Разбиваем тело на строки по \n (многострочные сообщения)
    let segments: Vec<&str> = body.split('\n').collect();
    let mut result = Vec::with_capacity(segments.len());
    let mut in_code_block = false;

    for (i, segment) in segments.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();

        if i == 0 {
            // Первая строка: [время] <отправитель>
            if !time.is_empty() {
                spans.push(Span::styled(
                    time.to_string(),
                    Style::default().fg(theme.chat_timestamp),
                ));
            }
        } else {
            // Продолжение многострочного сообщения: отступ вместо префикса
            const CONTINUATION_INDENT: &str = "    ";
            spans.push(Span::styled(
                CONTINUATION_INDENT.to_string(),
                body_style,
            ));
        }

        let code_style = Style::default().fg(theme.chat_url).add_modifier(Modifier::DIM);

        // Обработка fenced code blocks (```)
        let trimmed = segment.trim();
        let is_opening_fence = trimmed.starts_with("```");
        let is_closing_fence = in_code_block && is_opening_fence;

        if is_opening_fence && !in_code_block {
            // Открывающий ``` — переключаем режим, рисуем маркер
            in_code_block = true;
            let lang = trimmed.strip_prefix("```").unwrap_or("").trim();
            let marker = if lang.is_empty() { "```".to_string() } else { format!("```{lang}") };
            spans.push(Span::styled(marker, code_style));
            result.push(Line::from(spans));
            continue;
        }

        if is_closing_fence {
            // Закрывающий ``` — переключаем режим, рисуем маркер
            in_code_block = false;
            spans.push(Span::styled("```".to_string(), code_style));
            result.push(Line::from(spans));
            continue;
        }

        if in_code_block {
            // Строка внутри code block: без md-парсинга, вся в code_style
            spans.push(Span::styled((*segment).to_string(), code_style));
            result.push(Line::from(spans));
            continue;
        }

        // Парсим Markdown + URL в сегменте
        let body_spans = parse_inline_md(segment, body_style, code_style, url_style);
        spans.extend(body_spans);

        result.push(Line::from(spans));
    }

    // Если блок кода остался незакрытым — закрываем принудительно для
    // корректного отображения следующих сообщений (состояние in_code_block
    // не сохраняется между сообщениями).
    result
}

/// Построить `Line` со стилизованными совпадениями для поискового результата.
///
/// Парсит `body_hl` (с маркерами `\x01`/`\x02` от FTS5 highlight()) —
/// совпадающие фрагменты получают `chat_search_highlight()`, остальное —
/// обычный стиль тела.
pub fn make_search_result_line(
    item: &crate::history::SearchResultItem,
    theme: &Theme,
) -> Line<'static> {
    let dir = match item.direction {
        crate::history::Direction::Incoming => "→",
        crate::history::Direction::Outgoing => "←",
    };
    let ts = format_ts_unix(item.timestamp);
    let prefix = format!("  {dir} [{ts}] ");
    let body_style = Style::default().fg(theme.chat_other);
    let hl_style = theme.chat_search_highlight();

    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(prefix, body_style));

    // Разбиваем body_hl по маркерам highlight()
    let mut in_hl = false;
    let mut chunk = String::new();
    for ch in item.body_hl.chars() {
        match ch {
            '\x01' => {
                if !chunk.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut chunk), body_style));
                }
                in_hl = true;
            }
            '\x02' => {
                if !chunk.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut chunk), hl_style));
                }
                in_hl = false;
            }
            c => chunk.push(c),
        }
    }
    if !chunk.is_empty() {
        if in_hl {
            spans.push(Span::styled(chunk, hl_style));
        } else {
            spans.push(Span::styled(chunk, body_style));
        }
    }

    Line::from(spans)
}

/// Вести ли тело как комнатный трафик (XEP-0045 §8.1).
///
/// Комната — это буфер `BufferKind::Muc` по адресу получателя: его заводит
/// `/join`, а приехавшие groupchat-строка и presence участника только
/// повышают до него чужой буфер. Адрес с ресурсом комнатой быть не может:
/// `room@conf/nick` — личное сообщение участнику (§8.3), и `groupchat` на
/// него запрещён.
pub fn conversation_is_a_room(app: &App, to: &Jid) -> bool {
    to.resource().is_none()
        && app
            .buffers
            .find_by_jid(&to.to_bare().to_string())
            .is_some_and(|idx| app.buffers.buffers[idx].kind == BufferKind::Muc)
}

/// Описывают ли два адреса один разговор — целиком или голыми JID. Ключи
/// отметок «печатает» строятся из адресов приехавших станций, а спрашиваются
/// они адресом открытого буфера; сравнение строк тут выбрало бы одну из двух
/// половинок и потеряло либо участников комнаты, либо устройства контакта.
/// Неразбираемый ключ (псевдо-JID search-буфера) совпадает только целиком.
pub fn same_conversation(key: &str, jid: &str) -> bool {
    key == jid || canonical_bare_jid(key).is_ok_and(|bare| bare == jid)
}

/// Ключ разговора для адреса станции: по нему буфер находят и на приёме, и на
/// локальном эхе — одна дорога, одно правило. Личное сообщение участнику
/// комнаты (XEP-0045 §8.3, `room@conf/nick`) живёт под полным JID: срез до
/// голого клада личную реплику в общий transcript комнаты, а эхо ответа
/// рисовало её там же, хотя по сети она шла одному человеку. Ресурс обычного
/// контакта — наоборот, чужое устройство, и `alice/телефон` с `alice/ноутбук`
/// обязаны остаться одним разговором. Различает эти два ресурса только одно:
/// голый JID уже известен как комната.
pub fn conversation_key(buffers: &BufferManager, jid: &Jid) -> String {
    let is_occupant = jid.resource().is_some()
        && buffers
            .find_by_jid(&jid.to_bare().to_string())
            .is_some_and(|idx| buffers.buffers[idx].kind == BufferKind::Muc);
    if is_occupant {
        jid.to_string()
    } else {
        jid.to_bare().to_string()
    }
}

/// Разбить текст на чанки не длиннее `max_bytes` байт (UTF-8-safe).
/// Возвращает исходный текст в единственном чанке, если `max_bytes == 0`.
pub fn chat_title(connected: bool, above: usize, scroll: usize, typing: bool) -> String {
    let icon = if connected { "●" } else { "○" };
    let mark = if typing { " ✎" } else { "" };
    match (above, scroll) {
        (0, 0) => format!(" Chat {icon}{mark} "),
        (a, 0) => format!(" Chat {icon}{mark} ↑{a} "),
        (0, s) => format!(" Chat {icon}{mark} ↓{s} "),
        (a, s) => format!(" Chat {icon}{mark} ↑{a} ↓{s} "),
    }
}

/// Построить сгруппированный по группам список для рендера ростера.
/// Построить сгруппированный по группам список виджетов ростера.
///
/// Каждый элемент — либо заголовок группы (стиль `roster_group_header`), либо
/// контакт (стиль `roster_item`/`roster_highlight`). Контакты без групп
/// попадают в секцию «☰ General» в начале. Если у контакта несколько групп —
/// он отображается в первой (по алфавиту).
///
/// Возвращает (виджеты, ключи): второй вектор — нормализованный JID для каждого
/// элемента (`None` — заголовок группы, `Some(key)` — контакт). Ключом можно
/// достать запись из `app.roster`.
pub fn build_grouped_roster(app: &App) -> (Vec<ListItem<'static>>, Vec<Option<String>>) {
    // Собираем контакты в упорядоченный список
    let ordered: Vec<(&String, &RosterEntry)> = {
        let mut v: Vec<_> = app.roster.iter().collect();
        // Стабильный порядок по группам: сначала без группы, потом по группам.
        v.sort_by(|(_, a), (_, b)| {
            let a_grp = a.groups.first().map(|s| s.as_str()).unwrap_or("");
            let b_grp = b.groups.first().map(|s| s.as_str()).unwrap_or("");
            a_grp.cmp(b_grp)
                .then_with(|| a.jid.cmp(&b.jid))
        });
        v
    };

    let mut groups: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    let mut no_group: Vec<usize> = Vec::new();
    let mut jid_keys: Vec<Option<String>> = Vec::new(); // per-entry key, parallel to ordered

    for (i, (jid, entry)) in ordered.iter().enumerate() {
        if entry.groups.is_empty() {
            no_group.push(i);
        } else {
            let grp = entry.groups[0].as_str();
            groups.entry(grp).or_default().push(i);
        }
        jid_keys.push(Some((*jid).clone()));
    }

    let mut items: Vec<ListItem<'static>> = Vec::new();
    let mut roster_idx: Vec<Option<String>> = Vec::new();

    // 1. Секция без группы
    if !no_group.is_empty() {
        items.push(
            ListItem::new(" ☰ General")
                .style(Style::default().fg(app.theme.roster_group_header)),
        );
        roster_idx.push(None); // заголовок — не контакт
        for &i in &no_group {
            let (_, entry) = ordered[i];
            items.push(make_roster_contact_line(entry, app));
            roster_idx.push(jid_keys[i].clone());
        }
    }

    // 2. Группы по алфавиту
    let mut group_names: Vec<&&str> = groups.keys().collect();
    group_names.sort();
    for name in group_names {
        let contacts = &groups[name];
        items.push(
            ListItem::new(format!(" ☰ {name}"))
                .style(Style::default().fg(app.theme.roster_group_header)),
        );
        roster_idx.push(None); // заголовок — не контакт
        for &i in contacts {
            let (_, entry) = ordered[i];
            items.push(make_roster_contact_line(entry, app));
            roster_idx.push(jid_keys[i].clone());
        }
    }

    // Если групп нет и контакты все без групп — просто список контактов
    if items.is_empty() {
        for i in 0..ordered.len() {
            let (_, entry) = ordered[i];
            items.push(make_roster_contact_line(entry, app));
            roster_idx.push(jid_keys[i].clone());
        }
    }

    (items, roster_idx)
}

/// Одна строка контакта в ростере: иконка + имя/ник + настроение + стиль.
pub fn make_roster_contact_line(entry: &RosterEntry, app: &App) -> ListItem<'static> {
    let mood_suffix = app.contact_moods.get(&entry.jid)
        .map(|m| format!(" 🎭{m}"))
        .unwrap_or_default();
    let mut style = Style::default().fg(app.theme.roster_item);
    if entry.presence == RosterPresence::Offline {
        style = style.add_modifier(Modifier::DIM);
    }
    if app.current_target.as_deref() == Some(entry.jid.as_str()) {
        style = style.fg(app.theme.roster_highlight).add_modifier(Modifier::BOLD);
    }
    ListItem::new(format!("{}{}", entry.display, mood_suffix)).style(style)
}

pub fn ui(frame: &mut ratatui::Frame, app: &App) {
    let area = frame.area();

    // Вся геометрия — из screen_layout: мышиный хит-тест считает в точности эти
    // же прямоугольники, иначе клик промахивается мимо нарисованного.
    let tab_visible = app.tab_visible();
    let input_h = app.input_height(area.height);
    let screen = screen_layout(area, tab_visible, app.roster_width(), input_h);

    // --- Tab bar ---
    if tab_visible {
        let tab_area = screen.tab;
        let max_title = tab_max_title(tab_area.width, app.buffers.len());
        let sep_style = Style::default().fg(app.theme.tab_inactive);
        // Вкладки в одну строку влезают не всегда: окно считает tab_window, и оно же
        // обслуживает клик. Активный буфер обязан остаться на экране.
        let (first, last) = tab_visible_range(app, tab_area.width);
        let mut spans: Vec<Span> = Vec::new();
        if first > 0 {
            spans.push(Span::styled(TAB_EDGE, sep_style));
            spans.push(Span::styled(TAB_SEP, sep_style));
        }
        let visible = app
            .buffers
            .tab_items()
            .enumerate()
            .skip(first)
            .take(last.saturating_sub(first));
        for (i, buf) in visible {
            if i > first {
                spans.push(Span::styled(TAB_SEP, sep_style));
            }
            // Рендер и хит-тест клика строят подпись одной tab_label: иначе
            // клик попадал бы в соседнюю вкладку.
            let (label, _) = tab_label(buf, i == app.buffers.active, max_title);
            let style = if i == app.buffers.active {
                app.theme.tab_active_style()
            } else {
                app.theme.tab_style()
            };
            spans.push(Span::styled(label, style));
        }
        if last < app.buffers.len() {
            spans.push(Span::styled(TAB_SEP, sep_style));
            spans.push(Span::styled(TAB_EDGE, sep_style));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), tab_area);
    }

    // Видимые строки внутри блоков — это внутренности из screen_layout, те же,
    // по которым кликает мышь.
    let roster_height = screen.roster_inner.height as usize;
    app.roster_visible_height.set(roster_height);
    let chat_height = screen.chat_inner.height as usize;

    // --- Ростер (offset = сдвиг от начала) ---
    // Строим сгруппированный по группам список: секции (Friends:, Family:) и
    // контакты под ними. Если групп нет вообще — плоский список как раньше.
    // `roster_idx[i]` — нормализованный JID контакта для i-го элемента
    // (None = заголовок группы).
    let (grouped, _roster_idx) = build_grouped_roster(app);
    let roster_total = grouped.len();
    let roster_from = app.roster_offset.min(roster_total.saturating_sub(1));
    let roster_to = (roster_from + roster_height).min(roster_total);
    let roster_below = roster_total.saturating_sub(roster_to);

    let roster_items: Vec<ListItem> = grouped[roster_from..roster_to]
        .to_vec();

    let roster_title = match (app.roster_offset, roster_below) {
        (0, 0) => " Roster ".into(),
        (u, 0) => format!(" Roster ↑{u} "),
        (0, d) => format!(" Roster ↓{d} "),
        (u, d) => format!(" Roster ↑{u} ↓{d} "),
    };
    let roster_block = Block::default()
        .borders(Borders::ALL)
        .title(roster_title)
        .border_style(Style::default().fg(app.theme.roster_border))
        .title_style(Style::default().fg(app.theme.roster_title));
    let roster_highlight = if app.focus == FocusTarget::Roster {
        Style::default().fg(app.theme.roster_highlight).add_modifier(Modifier::REVERSED)
    } else {
        Style::default().fg(app.theme.roster_highlight)
    };
    let roster = List::new(roster_items)
        .block(roster_block)
        .highlight_style(roster_highlight)
        .highlight_symbol("▸ ");
    // Clear перед рендером ростера — при скролле/смене списка старый
    // контент может быть длиннее нового.
    frame.render_widget(Clear, screen.roster);
    // Используем stateful-рендер, чтобы подсветка (highlight_style + ▸)
    // визуально показывала выбранный контакт. Без ListState эти стили
    // игнорируются — клавиатурная навигация есть, но не видна.
    let rel_sel = if app.focus == FocusTarget::Roster
        && app.roster_selected >= roster_from
        && app.roster_selected < roster_to
    {
        Some(app.roster_selected - roster_from)
    } else {
        None
    };
    let mut roster_state = ListState::default();
    roster_state.select(rel_sel);
    frame.render_stateful_widget(roster, screen.roster, &mut roster_state);

    // --- Чат (используем активный буфер) ---
    // Clear перед рендером: при смене буфера старый контент может быть длиннее
    // нового, и без очистки снизу остаются мусорные символы.
    frame.render_widget(Clear, screen.chat);

    let messages = &app.buffers.active().messages;
    let scroll = app.buffers.active().scroll;
    let (chat_start, chat_end) = app.buffers.active().visible_window(chat_height);

    let chat_above = chat_start; // older lines above the visible window
    // Индикатор относится к открытому разговору, поэтому спрашивается адресом
    // его буфера. У комнаты он горит, когда печатает любой участник: станция
    // приезжает под ником (`room@conf/nick`), а сопоставляется по голому JID.
    let typing = app
        .buffers
        .active()
        .jid
        .as_deref()
        .is_some_and(|jid| app.is_typing(jid, Instant::now()));
    let chat_header = chat_title(app.connected, chat_above, scroll, typing);

    // Строим Lines с гиперссылками для URL
    // Если активен поиск, подсвечиваем совпадающие строки.
    let search_info = if app.search_active && !app.search_matches.is_empty() {
        let total = app.search_matches.len();
        let pos = app.search_match_pos.map(|p| p + 1).unwrap_or(0);
        format!("🔍 {:>3}/{}", pos, total)
    } else if app.search_active {
        "🔍 0/0".to_string()
    } else {
        String::new()
    };

    let mut chat_lines: Vec<Line<'static>> = Vec::with_capacity(chat_end - chat_start);

    let active_idx = app.buffers.active;
    if let Some(items) = app.search_result_items.get(&active_idx) {
        // Search-буфер: проверяем префикс каждой строки для выбора стиля.
        // ── заголовок группы, ┊ контекст, →/← совпадение.
        let ctx_style = Style::default().fg(app.theme.chat_other).add_modifier(Modifier::DIM);
        let group_style = Style::default().fg(app.theme.chat_title).add_modifier(Modifier::BOLD);

        for rel in 0..(chat_end - chat_start) {
            let abs = chat_start + rel;
            let msg = &messages[abs];
            let trimmed = msg.trim_start();

            if trimmed.starts_with("──") {
                // Заголовок группы
                chat_lines.push(Line::from(Span::styled(msg.clone(), group_style)));
            } else if trimmed.starts_with('┊') {
                // Контекстная строка
                chat_lines.push(Line::from(Span::styled(msg.clone(), ctx_style)));
            } else if trimmed.starts_with('→') || trimmed.starts_with('←') {
                // Строка совпадения — ищем item по body
                let body_part = msg.split("] ").nth(1).unwrap_or(msg);
                let found = items.iter().find(|item| body_part.contains(&item.body));
                match found {
                    Some(item) => chat_lines.push(make_search_result_line(item, &app.theme)),
                    None => chat_lines.extend(make_message_line(msg, &app.theme)),
                }
            } else {
                // Заголовок буфера, пустая строка, разделитель
                chat_lines.extend(make_message_line(msg, &app.theme));
            }
        }
    } else {
        // Обычный буфер или search-буфер без структурированных данных
        for rel in 0..(chat_end - chat_start) {
            let abs = chat_start + rel;
            let msg = &messages[abs];
            let lines = make_message_line(msg, &app.theme);
            if app.search_active && app.search_matches.contains(&abs) {
                let hl = app.theme.chat_search_highlight();
                for mut line in lines {
                    line.style = hl;
                    chat_lines.push(line);
                }
            } else if app.copy_mode && app.copy_selection.contains(&abs) {
                // Режим копирования: выделяем выбранные сообщения
                let hl = Style::default()
                    .fg(app.theme.chat_other)
                    .add_modifier(Modifier::REVERSED);
                for mut line in lines {
                    line.style = hl;
                    chat_lines.push(line);
                }
            } else {
                chat_lines.extend(lines);
            }
        }
    }
    let chat_block_title = if search_info.is_empty() {
        chat_header
    } else {
        format!("{}  |  {}", chat_header, search_info)
    };
    let chat_block = Block::default()
        .borders(Borders::ALL)
        .title(chat_block_title)
        .border_style(Style::default().fg(app.theme.chat_border))
        .title_style(Style::default().fg(app.theme.chat_title));
    let log = Paragraph::new(chat_lines).block(chat_block).wrap(Wrap { trim: false });
    frame.render_widget(log, screen.chat);

    // --- Строка ввода ---
    frame.render_widget(Clear, screen.input);
    let input_block_title = if app.search_active {
        format!(" Find: {} ", app.search_query)
    } else {
        match &app.current_target {
            Some(t) => format!(" Input → {t} "),
            None => " Input ".into(),
        }
    };
    let input_block = Block::default()
        .borders(Borders::ALL)
        .title(input_block_title)
        .border_style(Style::default().fg(app.theme.input_border))
        .title_style(Style::default().fg(app.theme.input_title));
    let input_area = input_block.inner(screen.input);
    frame.render_widget(input_block, screen.input);
    if app.search_active {
        // В режиме поиска показываем запрос текстом, а не TextArea:
        // содержимое ввода не должно смешиваться с поиском.
        let search_text = if app.search_query.is_empty() {
            Line::from(Span::styled(
                "Type to search...",
                Style::default().fg(app.theme.input_text).add_modifier(Modifier::DIM),
            ))
        } else {
            Line::from(Span::styled(
                app.search_query.clone(),
                Style::default().fg(app.theme.input_text),
            ))
        };
        frame.render_widget(Paragraph::new(search_text), input_area);
    } else {
        frame.render_widget(&app.input, input_area);
    }

    // --- Строка статуса ---
    let total_unread = app.buffers.total_unread();
    let unread_str = if total_unread > 0 {
        format!(" [{} unread]", total_unread)
    } else {
        String::new()
    };
    let mood_str = app.own_mood.as_ref()
        .map(|m| format!(" 🎭{m}"))
        .unwrap_or_default();
    let sm_str = if app.sm_active {
        " 📡"
    } else {
        ""
    };
    let ox_str = if app.ox_active {
        " 🔑"
    } else {
        ""
    };
    let copy_str = if app.copy_mode {
        format!(" 📋COPY[{}/{}]", app.copy_selection.len(), app.buffers.active().messages.len())
    } else {
        String::new()
    };
    let status_conn = format!(
        " {} {} ",
        if app.connected { "●" } else { "○" },
        if app.connected { "Connected" } else { "Disconnected" },
    );
    let status_rest = format!(
        " |  {}  {}{}{}{}{}{}",
        app.jid,
        app.current_target.as_ref().map(|t| format!("→ {t}")).unwrap_or_default(),
        mood_str,
        sm_str,
        ox_str,
        copy_str,
        unread_str,
    );
    let status_conn_style = Style::default().fg(
        if app.connected { app.theme.status_connected } else { app.theme.status_disconnected },
    );
    let status_line = Line::from(vec![
        Span::styled(status_conn, status_conn_style),
        Span::styled(status_rest, Style::default().fg(app.theme.status_fg)),
    ]);
    frame.render_widget(Paragraph::new(status_line), screen.status);

    // --- Контекстное меню (правый клик) ---
    if app.context_menu.visible {
        render_context_menu(frame, app);
    }
}
