//! Приложение: App, команды, скролл, рендер.
//!
//! Выделено из `tui.rs` в ходе рефакторинга Phase 3.

use crate::buffer::{BufferKind, BufferManager};
use crate::completion::{self, TabState};
use crate::config::{NewlineModifier, ScrollAction, UiConfig};
use crate::filepick;
use crate::help::{self, BrowseSource};
use crate::history::{self, History};
use crate::mam::{MamConfig, MamEngine, MamEvent, MamUserCmd};
use crate::spell::SpellChecker;
use crate::terminal::{notify_osc777, render_with_sync, TerminalCapabilities};
use crate::theme::Theme;
use crate::ui::ui;
use crate::ui::{
    build_grouped_roster, canonical_bare_jid, conversation_is_a_room, conversation_key,
    copy_mode_report, copy_to_clipboard, execute_menu_action, handle_mouse, jid_rejection,
    line_text, line_to_message_key, open_context_menu_here, same_conversation, screen_layout,
    strip_markdown, CopiedVia, BACKFILL_MARK,
};
use crate::xmpp::bare_key;
use crate::xmpp::{XmppCommand, XmppEvent};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    style::Style,
    Terminal,
};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tui_textarea::{CursorMove, TextArea};
use xmpp_parsers::jid::Jid;

pub mod commands;
pub use commands::*;
pub mod event;
pub mod notify;
pub mod scroll;
pub use scroll::*;

/// Высота строки ввода (строк).
/// Минимальная высота поля ввода (строк).
pub const INPUT_HEIGHT: u16 = 3;

/// Вычислить высоту поля ввода: не меньше INPUT_HEIGHT, не больше
/// input_expand_pct% от высоты терминала. Расширяется под содержимое.
pub fn input_lines_to_height(lines: usize, expand_pct: u16, total_height: u16) -> u16 {
    let min_h = INPUT_HEIGHT;
    let max_h = (total_height * expand_pct.min(99).max(1) / 100).max(min_h);
    // Block::borders(Borders::ALL) занимает 2 строки (top + bottom).
    let want = lines as u16 + 2;
    want.clamp(min_h, max_h)
}

#[cfg(test)]
mod tests_input_height {
    use super::*;

    #[test]
    fn test_input_lines_to_height_few_lines_stays_at_minimum() {
        // 2 строки в терминале 40 строк — want=2+2=4 > min_h=3 → 4
        let h = input_lines_to_height(2, 30, 40);
        assert_eq!(h, 4, "2 строки → расширяется до 4");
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

/// Сколько XMPP-событий приёмник берёт за один проход GUI-цикла.
///
/// Раньше стояло 5 — «меньше задержка ввода», и именно это дорожало лавину:
/// выкладка архива комнаты (2008 строк, 41 страница по 50) требовала 402
/// такт, а такт — это сон `poll` (200 мс в фокусе, до 2 с без него) плюс кадр,
/// то есть полторы минуты на ленту там, где провод справился за 4 с. Мера
/// 26-12-2026 (`cpu_sim_tests::cpu_sim_лавина_архивных_строк`, debug-сборка):
/// станция стоит 0,065 мс CPU, кадр — 38 мс и от длины ленты не зависит.
/// Значит задержку клавиши ограничивает сверху как раз этот бюджет:
/// 512 × 0,065 мс + кадр ≈ 71 мс худшего пролёта, и только во время шторма, —
/// зато вся выкладка влезает в четыре прохода вместо 402. Число держит тест
/// `tests_такт::test_бюджет_прохода_дешевле_такта_сна`: он не даст бюджету
/// разойтись с ценой станции.
pub const MAX_EVENTS_PER_TICK: usize = 512;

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

/// Доступность словом на языке протокола — для `/whois`: `◐` читается не
/// всяким терминалом, а `Debug` перечисления выдал бы `Xa` там, где на проводе
/// `xa`.
pub fn presence_word(p: RosterPresence) -> &'static str {
    match p {
        RosterPresence::Online => "available",
        RosterPresence::Away => "away",
        RosterPresence::Xa => "extended away",
        RosterPresence::Dnd => "do not disturb",
        RosterPresence::Offline => "offline",
    }
}

/// Значок доступности участника комнаты — та же глифа, что в ростере, но без
/// пробела и только для «ненормальной» доступности: `chat` и её отсутствие
/// значка не получают, иначе список выглядел бы так, будто вся комната
/// разбежалась.
pub fn occupant_show_icon(show: Option<&str>) -> &'static str {
    let p = match show {
        Some("away") => RosterPresence::Away,
        Some("xa") => RosterPresence::Xa,
        Some("dnd") => RosterPresence::Dnd,
        _ => return "",
    };
    presence_icon(p).trim_end()
}

/// Причина отказа из `<error/>`: поля для ошибки у `Presence` нет, станция
/// несёт её в `payloads`. Конфликт ника (`conflict`, XEP-0045 §7.2.8) обязан
/// называться своим именем — «presence error» без условия человеку не говорит
/// ничего, а разбирать `StanzaError` нельзя: он падает на станции, где сервер
/// добавил что-то не то, а ронять из-за этого приём событий нельзя.
pub fn presence_error_text(pres: &xmpp_parsers::presence::Presence) -> String {
    stanza_error_text(&pres.payloads)
}

/// То же для отказа на сообщение (RFC 6121 §5.2.2): `<error/>` лежит в тех же
/// `payloads`, форма одна на все виды станций (RFC 6120 §8.3.2).
pub fn message_error_text(msg: &xmpp_parsers::message::Message) -> String {
    stanza_error_text(&msg.payloads)
}

/// Разбор `<error/>` по общей форме: имя условия из пространства имён
/// `xmpp-stanzas` плюс человеческий `<text/>`, если сервер его удосужился
/// прислать.
fn stanza_error_text(payloads: &[minidom::Element]) -> String {
    const STANZA_NS: &str = "urn:ietf:params:xml:ns:xmpp-stanzas";
    let Some(err) = payloads.iter().find(|el| el.name() == "error") else {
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
/// Снимок сгруппированного ростера для переиспользования между кадрами
/// (см. `ui::build_grouped_roster`).
#[derive(Debug)]
pub struct RosterCache {
    /// Отпечаток входного состояния на момент постройки.
    pub fingerprint: u64,
    pub items: Vec<ratatui::widgets::ListItem<'static>>,
    pub keys: Vec<Option<String>>,
}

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
/// присутствии (XEP-0045 §7.2.2). Поля `None`, если сервер их не раскрыл — в
/// анонимной комнате `jid` не видит никто, кроме модераторов, а `role`
/// отсутствует у ушедших. `show` — доступность из `<show/>` той же станции
/// (XEP-0045 §7.7); `None` — участник доступен, а не «данных нет».
#[derive(Debug, Clone, PartialEq)]
pub struct Occupant {
    pub nick: String,
    pub jid: Option<String>,
    pub affiliation: Option<String>,
    pub role: Option<String>,
    pub show: Option<String>,
}

/// Один живой ресурс (девайс) контакта: имя ресурса из JID, его `show` и текст
/// `<status/>`, приехавший тем же стэнзом. Текст хранится рядом с `show`, а не
/// в общей копилке на контакт: «телефон: dnd» и «телефон: dnd, в машине» —
/// разные вещи, а `/whois` обязан показать, кто из девайсов что о себе сказал.
/// Стэнз без `<status/>` снимает текст этого ресурса (RFC 6121 §4.7.2:
/// availability-state одного ресурса заменяется целиком), поэтому текст
/// переживает только те обновления доступности, которые его не затирают.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactResource {
    pub name: String,
    pub show: RosterPresence,
    pub status: Option<String>,
}

/// Настроение контакта (XEP-0107): имя из `<mood/>` плюс подпись `<text/>`.
///
/// Хранятся обе половины, а не одна склеенная строка: строке ростера нужно
/// короткое `🎭happy`, а заголовку чата и `/whois` — то, ради чего человек и
/// написал подпись. Прежняя `HashMap<String, String>` держала только имя:
/// `<text/>` жил локальной переменной в обработчике станцы и до досье не
/// доезжал никогда.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactMood {
    /// Имя из `<mood/>` — `happy`, `anxious`, …
    pub name: String,
    /// Подпись `<text/>`, если она не пустая.
    pub note: Option<String>,
}

impl ContactMood {
    /// Как печатать настроение человеку: `happy` или `happy (кофе привёз)`.
    pub fn display(&self) -> String {
        match self.note.as_deref().map(str::trim) {
            Some(note) if !note.is_empty() => format!("{} ({note})", self.name),
            _ => self.name.clone(),
        }
    }
}

/// Динамическая сводка об открытом разговоре: её печатает заголовок рамки чата
/// и ею же питается `/whois` — одна сборка на два места, иначе они разошлись
/// бы первыми же днями.
///
/// `None` означает «данных нет», а не «данных нет и не предвидится»: серый
/// значок там, где сервер ничего не сказал, выглядел бы утверждением, что
/// собеседник недоступен. Пустая сводка — молчание, и это единственный
/// честный ответ до первого presence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatContext {
    /// Агрегированная доступность собеседника — максимум по живым ресурсам
    /// (см. порядок [`RosterPresence`]).
    pub presence: Option<RosterPresence>,
    /// Текст `<status/>` самого свежего живого ресурса, написавшего что-то.
    pub status: Option<String>,
    /// Настроение контакта (XEP-0107) — имя и подпись, если она есть:
    /// `happy (кофе привёз)`.
    pub mood: Option<String>,
    /// Сколько живых ресурсов (девайсов) у контакта.
    pub devices: usize,
    /// Комната: сколько участников известно.
    pub occupants: Option<usize>,
    /// Комната: тема (`<subject/>`).
    pub topic: Option<String>,
    /// Комната: ник, под которым в ней стоим мы.
    pub my_nick: Option<String>,
    /// Комната: наша роль и постоянная связь с нею (`participant`/`none`).
    pub my_role: Option<String>,
}

impl ChatContext {
    /// Есть ли что сказать вовсе — иначе к заголовку нельзя приклеивать
    /// разделитель: пустая сводка показала бы висящую палочку.
    pub fn is_empty(&self) -> bool {
        self.presence.is_none()
            && self.status.is_none()
            && self.mood.is_none()
            && self.devices == 0
            && self.occupants.is_none()
            && self.topic.is_none()
    }
}

/// Элемент контекстного меню. Подпись — `String`, а не `&'static str`: пункт
/// обязан называть, с кем именно он собрался работать («Reply to @nick»,
/// «Open github.com»), а это известно только в момент открытия меню. Подпись
/// «Reply», за которой следует отказ, врёт не меньше, чем «Open in Browser»
/// над строкой без ссылки, — просто громче.
#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: String,
    pub action: MenuAction,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, action: MenuAction) -> Self {
        Self {
            label: label.into(),
            action,
        }
    }
}

/// Действие контекстного меню.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    /// Текст сообщения без markdown-разметки.
    CopyFormatted,
    /// Строка журнала целиком, как напечатана (с меткой времени и тегами).
    CopyRaw,
    /// Ссылка под курсором.
    CopyLink,
    /// Адрес: JID контакта, `jid` участника или адрес под курсором.
    CopyJid,
    /// Читаемое имя: имя из ростера, ник участника либо отправитель строки.
    CopyName,
    /// Сделать адресатом того, кто написал кликнутую строку.
    Reply,
    /// Вставить `@ник` в строку ввода — публичный ответ в комнате.
    Mention,
    Quote,
    OpenUrl,
    /// Открыть (или показать) вкладку разговора.
    OpenChat,
    /// Закрыть вкладку разговора.
    CloseChat,
    /// Подставить `/roster remove <jid>` в пустую строку ввода. Удаление из
    /// ростера необратимо и уносит историю, поэтому одноимённый пункт не
    /// имеет права совершать его по клику: Enter человека подтвердит.
    RemoveContact,
    /// Свернуть/развернуть группу ростера.
    ToggleGroup,
    /// Искать по открытому буферу нику либо адресу, выбранному в меню.
    SearchSender,
    AddWord,
    SuggestWords,
}

/// На что смотрит открытое меню. Отдельное поле, а не догадки по непустоте
/// `target`/`line`: адресат, ссылка и опечатка уживаются в одной строке и
/// различаются природой, а не длиной, — вывести из «target непустой» пункт
/// «Reply» означало бы сделать адресатом ссылку (так и было до 2026-12-22).
#[derive(Debug, Clone, PartialEq)]
pub enum MenuSubject {
    /// Ничего, к чему применим хоть один пункт: пустое место ленты, поле
    /// ввода, рамка. Меню над таким показывать нечем.
    Empty,
    /// Строка журнала чата, комнаты или служебного буфера.
    Message {
        /// Отправитель, как напечатан в угловых скобках (`alice@example.org`,
        /// `nick`, `me`); `None` — строка без тега (тема конференции, строка
        /// статуса, предпросмотр Hotlist).
        sender: Option<String>,
        /// Текст: тело реплики, а тега нет — вся строка без метки времени.
        body: Option<String>,
        /// Строку написали мы.
        own: bool,
        /// Активный буфер — комната (XEP-0045).
        room: bool,
        /// Кому уйдёт ответ: `room/nick` в комнате, адрес в 1-на-1. `None` —
        /// отвечать некому (служебный буфер, Hotlist, Search): пункта «Reply»
        /// тогда просто нет.
        reply_to: Option<String>,
    },
    /// Контакт ростера — ключ `app.roster`, а не нарисованный текст.
    Contact { key: String },
    /// Заголовок группы ростера.
    Group { name: String, collapsed: bool },
    /// Участник комнаты — снимок из `app.room_occupants` на момент открытия
    /// меню. Искать его по нику в момент выбора пункта значило бы дать отказ
    /// под подписью, которая обещала JID, если человек вышел из комнаты, пока
    /// меню висело открытым.
    Occupant { room: String, occupant: Occupant },
}

/// Контекстное меню (правый клик).
#[derive(Debug)]
pub struct ContextMenu {
    pub visible: bool,
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub x: u16,
    pub y: u16,
    /// На что открыто меню: источник всех пунктов. `target` и `line` держат
    /// значения (ссылку под курсором, текст строки), а «что это было» — контакт
    /// ли это, участник или строка журнала — знает только это поле.
    pub subject: MenuSubject,
    /// JID/URL под курсором, если есть.
    pub target: Option<String>,
    /// Кликнутая строка журнала целиком, как напечатана — с меткой времени и
    /// тегами. «Copy raw» обязана отдавать ровно то, что человек видел, а
    /// «Copy text» и «Quote» вычитают из неё тело через [`crate::ui::chat_line`].
    /// `None` — меню открыто не над строкой журнала (ростер, участники).
    pub line: Option<String>,
    /// Слово под курсором, которого словарь не знает. Отдельное поле, а не
    /// `target`: тот занят адресом и ссылкой, а добавляемое написание — не
    /// адресат и не URL, и смешивать их значило бы один из двух пунктов
    /// сделать лживым. Пусто, когда словаря нет или слово словарь устраивает.
    pub spell_word: Option<String>,
}

impl ContextMenu {
    pub fn new() -> Self {
        Self {
            visible: false,
            items: Vec::new(),
            selected: 0,
            x: 0,
            y: 0,
            subject: MenuSubject::Empty,
            target: None,
            line: None,
            spell_word: None,
        }
    }
}

/// Куда направлен фокус клавиатуры.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusTarget {
    Roster,
    Occupants,
    Input,
}

/// Что показывает окно Tab. Режим решается ровно один раз — при открытии окна
/// в [`App::handle_tab`] — и живёт внутри окна: рисовальщик, Enter и размер
/// окна разбирали бы строку ввода порознь и разъезжались бы с ней, как ростер
/// до того, как навигация и рисунок стали одной функцией.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PopupMode {
    /// Обычное дополнение: команды, адреса, значения аргументов.
    Completion,
    /// Browse-окно справки: список тем или значений аргументов слева, страница
    /// — справа (см. [`App::apply_help_candidate`]).
    Help(BrowseSource),
    /// Выбор файла: кандидаты — пути из каталога, Enter у каталога ведёт внутрь
    /// него, а не закрывает окно (см. [`App::apply_completion_selection`]).
    Files,
}

/// fzf-подобный popup для tab-completion.
///
/// Открывается по Tab вместо циклического перебора кандидатов.
/// Позволяет фильтровать список по мере ввода и выбирать стрелками.
#[derive(Debug, Clone)]
pub struct CompletionPopup {
    /// Все кандидаты (оригинальный список, нефильтрованный).
    pub candidates: Vec<String>,
    /// Индекс выбранного элемента (с учётом фильтра).
    pub selected: usize,
    /// Текущий фильтр (что пользователь набрал после открытия).
    pub filter: String,
    /// Смещение скролла внутри отфильтрованного списка.
    pub scroll_offset: usize,
    /// Части строки ввода до заменяемого слова.
    pub prefix: String,
    /// Часть после слова.
    pub suffix: String,
    /// Границы исходного слова (байты внутри `prefix..suffix`).
    pub bounds: (usize, usize),
    /// Что показывает окно — см. [`PopupMode`]. Хранится в самом окне, а не
    /// пересчитывается из строки ввода: пока окно открыто, человек набирает
    /// фильтр, и строка под окном перестаёт описывать то, что окно показывает.
    pub mode: PopupMode,
    /// Байт, с которого в кандидате начинается то, что читает фильтр. У окна
    /// файлов это имя после набранного пути ([`crate::filepick::Target::name_at`]):
    /// `/upload /tmp/s2probe/s2` ищет файл по «s2», а не по всему пути, —
    /// иначе буквы каталога находили бы то, чего в фильтре нет. Остальные окна
    /// фильтруются строкой целиком, там смещение нулевое.
    pub filter_from: usize,
}

impl CompletionPopup {
    /// Отфильтрованный список кандидатов по текущему фильтру.
    ///
    /// Ищет [`crate::fuzzy`] — подпоследовательность с оценкой, лучший
    /// кандидат первым. `contains` оставался ровно до того момента, как в
    /// окне оказался список файлов: `s26` не находило `screenshot_2026.png`, и
    /// окно молчало там, где поиск и нужен.
    pub fn filtered(&self) -> Vec<String> {
        let from = self.filter_from;
        crate::fuzzy::rank_by(&self.candidates, &self.filter, move |c| &c[from..])
            .into_iter()
            .cloned()
            .collect()
    }

    /// Сколько строк списка видно в попапе высотой `height` строк: рамка
    /// отнимает две, ещё одну отнимает строка фильтра — она рисуется поверх
    /// последнего ряда списка, и кандидат под ней всё равно не читается.
    pub fn visible_rows(height: u16) -> usize {
        (height as usize).saturating_sub(3).max(1)
    }

    /// Границы `[start, end)` видимого окна в отфильтрованном списке из `n`
    /// кандидатов. Расчёт один: каретку по окну двигает состояние, а рисуется
    /// окно этим же расчётом — иначе рисунок снова разъедется с навигацией, как
    /// было до 2026-12-22: `scroll_offset` двигался, но рисовальщик о нём не
    /// знал и всегда показывал начало списка.
    pub fn window_bounds(n: usize, scroll_offset: usize, visible: usize) -> (usize, usize) {
        let visible = visible.max(1);
        let start = scroll_offset.min(n.saturating_sub(visible));
        (start, (start + visible).min(n))
    }

    /// Подтянуть окно к каретке — сдвиг минимальный, ровно такой, чтобы
    /// выбранная строка осталась видимой. Обязан вызываться после любого
    /// движения каретки и после любой смены фильтра: список может сузиться
    /// так, что старое смещение окажется за его хвостом.
    pub fn follow_window(&mut self, visible: usize) {
        let visible = visible.max(1);
        let n = self.filtered().len();
        self.selected = if n == 0 { 0 } else { self.selected.min(n - 1) };
        let last_offset = n.saturating_sub(visible);
        self.scroll_offset = self.scroll_offset.min(last_offset);
        if self.selected < self.scroll_offset {
            self.scroll_offset = self.selected;
        } else if self.selected >= self.scroll_offset + visible {
            self.scroll_offset = (self.selected + 1 - visible).min(last_offset);
        }
    }
}

/// Приложение TUI.
pub struct App {
    pub buffers: BufferManager,
    pub roster: HashMap<String, RosterEntry>,
    pub input: TextArea<'static>,
    pub connected: bool,
    /// `/rawxml`: журнал входящих станций включён. Флаг нужен приложению,
    /// чтобы второй `/rawxml` переключал состояние обратно; решение печатать
    /// станции принимает воркер соединения (`set_stanza_logging`), ему флаг
    /// уезжает отдельной командой.
    pub rawxml: bool,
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
    /// Свёрнутые группы ростера: имя группы, а [`crate::ui::ROSTER_NO_GROUP`] —
    /// секция контактов без групп. Это состояние пользователя, а не деталь
    /// рендера: клавиши и список обязаны смотреть в один и тот же набор.
    pub roster_collapsed: BTreeSet<String>,
    /// Скрывать ли контакты без живого присутствия (F5). Вид, а не удаление:
    /// записи остаются в `roster`, счётчики считают их дальше.
    pub roster_hide_offline: bool,
    /// Смещение списка участников комнаты (скролл).
    pub occupants_offset: usize,
    /// Высота списка участников на последнем рендере.
    pub occupants_visible_height: Cell<usize>,
    /// Какой участник комнаты выделен.
    pub occupants_selected: usize,
    /// Фокус ввода: ростер, участники или поле ввода.
    pub(crate) focus: FocusTarget,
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
    /// Тостить ли OSC 777, когда терминал не в фокусе. Стартовое значение
    /// приходит из `[ui.notifications]`, дальше им распоряжается `/notify`.
    /// Флаг глобальный для всех разговоров: «выключил нотификации» не должно
    /// означать «выключил половину».
    pub notify: bool,
    /// Участники комнат MUC (room_jid → список участников в порядке появления).
    pub room_occupants: std::collections::HashMap<String, Vec<Occupant>>,
    /// Ник, под которым мы стоим в комнате (room_jid → ник). Публикует воркер:
    /// только он знает, какой ник подставил в `JoinRoom`. Пустая запись — не
    /// ошибка, а комната, вход в которую ещё не подтверждён.
    pub room_nicks: std::collections::HashMap<String, String>,
    /// Комнаты, из которых мы вышли **сами** и чьё `unavailable`-эхо ещё не
    /// приехало. По `room_nicks` такой уход не опознать: `LeaveRoom` снимает ник
    /// в момент отправки, а эхо приходит позже, и пустая запись не отличает
    /// собственный выход от чужого. Запись живёт до первого `unavailable` из
    /// комнаты и снимается новым входом.
    pub self_left_rooms: std::collections::HashSet<String>,
    /// Текущая цветовая тема.
    pub theme: Theme,
    /// История отправленных сообщений (ring buffer).
    pub input_history: Vec<String>,
    /// Текущая позиция в истории (None = свежий ввод).
    pub history_pos: Option<usize>,
    /// Неотправленный черновик, спрятанный на время прогулки по истории.
    /// Без него Up стирает набранное, а Down за концом истории отдаёт пустое
    /// поле вместо того, что человек только что печатал. Прячется первой
    /// стрелкой вверх, возвращается последней стрелкой вниз и стирается
    /// отправкой — черновик, ушедший на сервер, черновиком быть перестал.
    pub history_draft: String,
    /// Состояние Tab-completion.
    pub tab_state: Option<TabState>,
    /// fzf-подобный popup завершения (альтернатива tab_state).
    pub completion_popup: Option<CompletionPopup>,
    /// Сколько строк списка видно в окне дополнения на последнем рендере
    /// (высота попапа минус рамка и строка фильтра). Как и
    /// [`App::roster_visible_height`], высоту пишет рисовальщик: без неё
    /// навигация не знает, где у окна нижний край, и каретка уезжала за него.
    pub popup_visible_rows: Cell<usize>,
    /// Кэш высот чатовых строк: `(buf.id, Buffer::gen, idx, text_width)` →
    /// экранная высота. `chat_row_height` каждый кадр разбирал markdown и
    /// переносил всё окно ради одного числа (26 % стоимости кадра,
    /// `research/perf-plan.md`); ключ поколенческий — мутация содержимого
    /// обесценивает записи сама, чистка не нужна. Режим поиска
    /// (`search_result_items`) ходит мимо кэша: там высота зависит от набора
    /// совпадений. Сбрасывается при смене темы (`/theme`).
    pub height_cache: std::cell::RefCell<std::collections::HashMap<(usize, u64, usize, usize), u16>>,
    /// Кэш сгруппированного ростера: `ui::build_grouped_roster` на каждый
    /// кадр перестраивал все группы и все виджеты (~1,1 мс,
    /// `research/perf-plan.md`). Ключ — отпечаток входного состояния
    /// (ростер, присутствие, фильтры, свёрнутые группы, настроения, цель,
    /// тема): изменилось что угодно — отпечаток другой, инвалидационных
    /// хуков нет.
    pub roster_cache: std::cell::RefCell<Option<RosterCache>>,
    /// JID-кандидаты для автодополнения (ростер + недавние).
    pub jid_candidates: Vec<String>,
    /// MUC-кандидаты для `/join` (букмарки + MUC-буферы).
    pub muc_candidates: Vec<String>,
    /// Настроения контактов (XEP-0107). Ключ — голый JID, как у
    /// `RosterEntry::jid`: `mood` приходит с ресурсом, а настроение у
    /// человека одно, и ростер ищет именно по голому адресу.
    /// Живые ресурсы контактов: голый JID → список ресурсов в порядке
    /// последнего упоминания (самый свежий — последним). Ростер ключуется голым
    /// JID, а presence приходит с ресурсом — без этой таблицы уход одного
    /// девайса гасил контакт целиком, а `show` умершего ресурса вечно висел на
    /// строке. См. [`App::presence_of`].
    pub contact_resources:
        std::collections::HashMap<String, Vec<ContactResource>>,
    /// Настроение контакта по голому JID — имя и подпись (XEP-0107).
    pub contact_moods: std::collections::HashMap<String, ContactMood>,
    /// Тема комнаты по её голому JID (`<subject/>`, XEP-0045 §8.1). Раньше тема
    /// жила единственной строкой в ленте — `*** nick changed the topic to: …`,
    /// которая уползала вверх за десять реплик, и человек, вернувшийся во
    /// вкладку через час, не узнавал, о чём комната. Пустая тема не хранится:
    /// её сброс выглядит для наблюдателя так же, как её отсутствие, а
    /// различать эти два случая негде и незачем.
    pub room_topics: std::collections::HashMap<String, String>,
    /// Текущее собственное настроение (XEP-0107).
    pub own_mood: Option<String>,
    /// Текущий собственный статус (presence show).
    pub own_status_show: Option<String>,
    /// Текущий собственный статус (текст).
    pub own_status_text: Option<String>,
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
    /// (ключ разговора, тело, штамп) строк, только что вставленных из архива,
    /// которым ещё не нашли живое продолжение. Гонка офлайн-храна (п.9): та же
    /// реплика приходит с `<delay/>` раньше живой доставки — живая обязана
    /// встать на уже занятый архивный слот один раз, а не подавляться вечно:
    /// следующий «одни и те же слова» завтра — законная вторая реплика. Штамп
    /// нужен окном́: токен от строки недельной давности живое сообщение сегодня
    /// касаться не вправе.
    pub backfill_echo: std::collections::VecDeque<(String, String, i64)>,
    /// OX (XEP-0373) — кому уже сказали «сообщение не расшифровано». Выкладка
    /// архива приносит нечитаемый шифротекст пачкой: вешать предупреждение на
    /// каждую строку означало бы утопить ленту в одном и том же.
    pub ox_undecryptable_warned: std::collections::HashSet<String>,
    /// OX (XEP-0373) — кому уже сказали «ушло открытым текстом» при
    /// `encrypt = "auto"`: контакт без ключа в авто-режиме не исключение, а
    /// норма; повторять одно и то же на каждое сообщение — топить ленту.
    pub ox_encrypt_warned: std::collections::HashSet<String>,
    /// OX (XEP-0373) — режим шифрования аккаунта глазами TUI: `"off" |
    /// "auto" | "always"`, приехал на коннекте или с `/ox encrypt`. Свой
    /// человек: `/ox` без этой строки врал бы, что режим всегда `off`.
    pub ox_encrypt_mode: String,
    /// OX (XEP-0373) — снимок хранилища ключей (`contacts.json`) для
    /// `/ox keys`: приезжает на `/ox keys` и обновляется каждым событием,
    /// которое меняет связку «контакт → ключ».
    pub ox_contacts: Vec<crate::xmpp::OxContact>,
    /// OX (XEP-0373) — открыто ли дисковое хранилище ключей; `false` —
    /// связи живут только до рестарта, и `/ox keys` обязан это сказать.
    pub ox_keystore_available: bool,
    /// OX (XEP-0373) — персональные режимы шифрования (`/ox encrypt <режим>
    /// <jid>`), зеркало `OxState::contact_modes` для отчётных строк TUI.
    pub ox_contact_modes: std::collections::HashMap<String, String>,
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
    /// Разговоры, чей обход архива ведёт соединение (П.20): ключ — bare JID,
    /// тот же, что у сессии движка. Сюда попадает адресат, которому движок
    /// выдал план (`MamResult::arm`), и снимается, когда сессия кончилась. Пока
    /// ключ здесь, GUI-петля не отправляет продолжения движка: их уже отправил
    /// провод — в момент `<fin/>`, а не когда проснётся `poll(idle_ms)`.
    /// `pub` не по размаху доступа, а по соглашению `App`: поля структуры
    /// открываются тестам целым литералом (`..make_app()`).
    pub mam_walks: std::collections::HashSet<String>,
    /// TOFU: ожидание подтверждения сертификата сервера.
    /// `Some((host, fingerprint))` — диалог в процессе; main loop обрабатывает
    /// `y`/`n`/`Esc` для отправки TofuResponse.
    pub tofu_challenge: Option<(String, String)>,
    /// PEP-букмарки (XEP-0402). Обновляется из `XmppEvent::BookmarksUpdated`.
    pub bookmarks: Vec<crate::xep_0402::Bookmark>,
    /// Политика архивации сервера (XEP-0441), запрошенная соединением при
    /// коннекте. `None` — ответа ещё нет (или сервер не поддерживает XEP-0441),
    /// и тогда пустой архив объяснять нечем: выдумывать «не архивируется»
    /// хуже, чем промолчать. Нужна затем, что MAM не различает пустой архив и
    /// неархивируемый разговор.
    pub mam_prefs: Option<crate::xep_0441::MamPrefs>,
    /// Ожидание подтверждения `/mam history --all` (полная синхронизация).
    /// `Some(buf_idx)` — пользователь набрал команду, ждёт того же снова.
    /// При втором вводе — начинаем синхронизацию.
    pub mam_sync_pending: Option<usize>,
    /// Ожидание подтверждения `/remove`: `Some(bare jid)` — команда набрана,
    /// второй ввод того же контакта удаляет. Ключ — bare jid
    /// (`Jid::to_bare`), поэтому `Alice@t.org/Mobile` и `alice@t.org`
    /// — один контакт. Механика общая с `mam_sync_pending` (`confirm_twice`);
    /// индекс буфера здесь не годится — `/remove` принимает jid аргументом.
    pub pending_removal: Option<String>,
    /// Собеседники вне ростера, накопленные с прошлого открытия их чата
    /// (`[ui] strangers_tab`, `crate::strangers`). Список — вид: полный текст
    /// реплик лежит в истории, вкладка только показывает последнее слово и
    /// число реплик.
    pub strangers: Vec<crate::strangers::Parked>,
    /// `[ui] strangers_tab`: парковать ли чужие сообщения вообще. Читается один
    /// раз при создании приложения — меняться на ходу опция не умеет, как и
    /// остальные `[ui]`-настройки.
    pub strangers_enabled: bool,
    /// Ростер пришёл с сервера. До этого момента `roster` пуст не потому, что
    /// контактов нет, а потому, что их ещё не принесли: парковать всех подряд в
    /// первую секунду после коннекта — значит спрятать живую переписку.
    pub roster_ready: bool,
    /// XEP-0184: отправленные сообщения, ожидающие подтверждения доставки.
    /// id сообщения → (ключ разговора, строка-эхо). Индекс `(buf_idx,
    /// msg_idx)` не годился: за время ожидания эхо-строка уезжает из окна
    /// вместе с `max_lines`-trim, буфер пересобирается при `/clear`, а
    /// `MamBackfill` вставляет сверху пачку — галочка «✓» прилетала в
    /// соседнее сообщение или в чужой буфер.
    pub pending_receipts: std::collections::HashMap<String, (String, String)>,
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
    /// Позиция курсора в буфере для copy mode (индекс сообщения).
    /// `None` — курсор ещё не установлен (появится при первом j/k).
    pub copy_cursor: Option<usize>,
    /// Локальный кап `/upload` в байтах (`[account.upload] max_size`; 0 — локальной
    /// границы нет). Верить ему надо по метаданным файла **до** чтения: раньше
    /// размер узнавали уже после `fs::read`, и предупреждение про 50 MiB приходило,
    /// когда файл память уже занял (`upload_size_verdict`).
    pub upload_cap: u64,
    /// `max_file_size`, объявленный загрузочным компонентом (XEP-0363 §4); `None` —
    /// лимит ещё не обнаружен (в том числе когда сервис задан в обход disco).
    pub upload_component_limit: Option<u64>,
}

/// Ключи показанных строк буфера: `(sender, body)` для строк без метки времени
/// и `(sender, body, timestamp)` для строк с меткой. См. `App::seen_message_keys`.
type SeenKeys = (HashSet<(String, String)>, HashSet<(String, String, i64)>);

/// Ключи вида ростера в таблице `app_state`. Имена — часть формата базы: их
/// пишут и читают одни и те же методы, а молчаливое переименование стоило бы
/// потерянной раскладки при следующем запуске.
const ROSTER_VIEW_HIDE_OFFLINE_KEY: &str = "roster_hide_offline";
const ROSTER_VIEW_COLLAPSED_KEY: &str = "roster_collapsed";

/// Куда переставить каретку ростера одной клавишей.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterMove {
    Up,
    Down,
    Home,
    End,
}

/// Куда переставить каретку в окне дополнения одной клавишей. Стрелки циклуют
/// (переход с последнего кандидата на первый был и остался), а страница и
/// Home/End упираются в края списка — перелетать через весь список на
/// перевороте страницы хуже, чем остановиться на последнем кандидате.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionMove {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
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
        let max_lines = if ui.max_buffer_lines == 0 {
            2000
        } else {
            ui.max_buffer_lines
        };
        buffers.set_max_lines(max_lines);
        // MAM-конфиг: читаем поля ui до move в Self
        let gap_fill_days = ui.history_gap_fill_days;
        let gap_fill_step_days = ui.history_gap_fill_step_days;
        let strangers_tab = ui.strangers_tab;
        Self {
            buffers,
            roster: HashMap::new(),
            input,
            connected: false,
            rawxml: false,
            jid,
            current_target: None,
            roster_offset: 0,
            roster_visible_height: Cell::new(5),
            roster_selected: 0,
            roster_collapsed: BTreeSet::new(),
            roster_hide_offline: false,
            occupants_offset: 0,
            occupants_visible_height: Cell::new(5),
            occupants_selected: 0,
            focus: FocusTarget::Input,
            last_typed: Instant::now(),
            composing_sent: false,
            typing: Vec::new(),
            spell_checker,
            spell_highlights_for: None,
            // Читаем до того, как `ui` уедет в структуру: начальное значение
            // даёт `[ui.notifications]`, дальше распоряжается `/notify`.
            notify: ui.notifications.enabled,
            ui,
            context_menu: ContextMenu::new(),
            focused: true,
            room_occupants: std::collections::HashMap::new(),
            room_nicks: std::collections::HashMap::new(),
            self_left_rooms: std::collections::HashSet::new(),
            theme,
            input_history: Vec::new(),
            history_pos: None,
            history_draft: String::new(),
            tab_state: None,
            completion_popup: None,
            // До первого рендера исходим из попапа максимальной высоты —
            // рисовальщик перезапишет это своей высотой на каждом кадре.
            popup_visible_rows: Cell::new(CompletionPopup::visible_rows(12)),
            jid_candidates: Vec::new(),
            muc_candidates: Vec::new(),
            contact_resources: std::collections::HashMap::new(),
            contact_moods: std::collections::HashMap::new(),
            room_topics: std::collections::HashMap::new(),
            own_mood: None,
            own_status_show: Some("chat".to_string()),
            own_status_text: None,
            sm_active: false,
            sm_resumed: false,
            ox_active: ox_enabled,
            ox_fingerprint: None,
            ox_cached_keys: Vec::new(),
            ox_sig_status: std::collections::HashMap::new(),
            backfill_echo: std::collections::VecDeque::new(),
            ox_undecryptable_warned: std::collections::HashSet::new(),
            ox_encrypt_warned: std::collections::HashSet::new(),
            ox_encrypt_mode: "off".to_string(),
            ox_contacts: Vec::new(),
            ox_keystore_available: false,
            ox_contact_modes: std::collections::HashMap::new(),
            quit_requested: false,
            cmd_tx: None,
            mam_engine: MamEngine::new(MamConfig {
                page_size: 50,
                gap_fill_days,
                gap_fill_step_days,
                min_messages: 0,
                max_expand_rounds: 5,
            }),
            mam_walks: std::collections::HashSet::new(),
            tofu_challenge: None,
            bookmarks: Vec::new(),
            mam_prefs: None,
            mam_sync_pending: None,
            pending_removal: None,
            strangers: Vec::new(),
            strangers_enabled: strangers_tab,
            roster_ready: false,
            pending_receipts: std::collections::HashMap::new(),
            search_active: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_match_pos: None,
            search_pending: false,
            search_last_edit: None,
            search_result_items: HashMap::new(),
            height_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            roster_cache: std::cell::RefCell::new(None),
            copy_mode: false,
            copy_selection: HashSet::new(),
            copy_cursor: None,
            // Пока приложение не спросили, кап берётся из конфига по умолчанию:
            // 50 MiB — ровно тот порог, о котором раньше только предупреждали.
            upload_cap: crate::config::UploadConfig::default().max_size,
            upload_component_limit: None,
            history,
        }
    }

    /// Ширина ростера из `[ui] roster_width`. Ноль или пятьсот не оставляют колонок
    /// чату, поэтому граница зажимается.
    pub fn roster_width(&self) -> u16 {
        self.ui.roster_width.clamp(10, 60)
    }

    /// Свернуть или развернуть группу ростера.
    ///
    /// Каретка после переключения ставится явно, а не остаётся на прежнем номере
    /// строки: свернули — на заголовок (оттуда же и разворачивают), развернули —
    /// на первый контакт группы. Отдать её на откуп прежнему индексу означало бы
    /// потерять человека из вида при каждом нажатии.
    pub fn toggle_roster_group(&mut self, group: &str) {
        if !self.roster_collapsed.remove(group) {
            self.roster_collapsed.insert(group.to_string());
        }
        let collapsed = self.roster_collapsed.contains(group);
        let target = crate::ui::roster_rows(self).iter().position(|row| {
            match row {
                crate::ui::RosterRow::Header(name) => collapsed && name == group,
                crate::ui::RosterRow::Contact(key) => !collapsed
                    && self
                        .roster
                        .get(key)
                        .is_some_and(|entry| crate::ui::roster_group_of(entry) == group),
            }
        });
        if let Some(idx) = target {
            self.roster_selected = idx;
        }
        self.clamp_roster_view();
        self.save_roster_view();
    }

    /// F6: свёрнуто хоть что-то — разворачиваем всё, иначе сворачиваем всё разом.
    ///
    /// Именно полное состояние, а не «ещё на одну группу»: со «свернуть всё»
    /// остаются одни заголовки, и разворачивать их по одному — та самая работа,
    /// ради которой тумблер и заводят.
    pub fn toggle_all_roster_groups(&mut self) {
        if self.roster_collapsed.is_empty() {
            self.roster_collapsed = self.roster_group_names().into_iter().collect();
        } else {
            self.roster_collapsed.clear();
        }
        self.clamp_roster_view();
        self.save_roster_view();
    }

    /// Скрыть или показать контакты без живого присутствия (F5, как в mcabber).
    ///
    /// Каретка обязана остаться на видимом: скрываем — она уходит к ближайшему
    /// контакту, показываем — остаётся там, где её оставили. Возврат к тому, кого
    /// скрывали, пришлось бы платить памятью о выделении за экраном, а его никто
    /// не просил.
    pub fn toggle_roster_offline_visibility(&mut self) {
        let wanted = self.roster_selected_key();
        self.roster_hide_offline = !self.roster_hide_offline;
        self.park_roster_selection(wanted.as_deref());
        self.save_roster_view();
    }

    /// Шаг каретки по ростеру.
    ///
    /// Стрелки идут по **всем** строкам, заголовок — такая же строка, как
    /// контакт. Прежний пропуск заголовков был написан до сворачивания, а теперь
    /// свёрнутая группа — это один только заголовок: перешагивая через него,
    /// до группы нельзя ни дотянуться, ни развернуть её. При полностью свёрнутом
    /// ростере перешагивать было вообще не через что, и каретка замирала на месте.
    ///
    /// `Home`/`End` — жест «к человеку», а не «к краю списка»: прыгают к
    /// первому/последнему контакту. Когда ни один контакт не виден, прыгать к
    /// человеку некуда — тогда к первой/последней строке; раньше `End` в этом
    /// случае уезжал на нулевую строку, то есть наверх.
    pub fn move_roster_selection(&mut self, movement: RosterMove) {
        let rows = crate::ui::roster_rows(self);
        let total = rows.len();
        if total == 0 {
            self.roster_selected = 0;
            self.roster_offset = 0;
            return;
        }
        let is_contact = |i: usize| matches!(rows[i], crate::ui::RosterRow::Contact(_));
        self.roster_selected = match movement {
            RosterMove::Up => self.roster_selected.saturating_sub(1),
            RosterMove::Down => (self.roster_selected + 1).min(total - 1),
            RosterMove::Home => (0..total).find(|&i| is_contact(i)).unwrap_or(0),
            RosterMove::End => (0..total)
                .rev()
                .find(|&i| is_contact(i))
                .unwrap_or(total - 1),
        };
        if movement == RosterMove::Home {
            self.roster_offset = 0;
            return;
        }
        let visible = self.roster_visible_height.get().max(1);
        if self.roster_selected < self.roster_offset {
            self.roster_offset = self.roster_selected;
        } else if self.roster_selected >= self.roster_offset + visible {
            let new_offset = self.roster_selected + 1 - visible;
            self.roster_offset = new_offset.min(total.saturating_sub(visible));
        }
    }

    /// Записать вид ростера в `app_state` — ту же таблицу, где живут статус и
    /// настроение.
    ///
    /// Пишем в момент переключения, а не на выходе: `save_state` не вызывается
    /// ни при падении, ни при Ctrl-C, а раскладка окна — ровно та настройка,
    /// которую терять обиднее всего, потому что её никто не вводил словами.
    fn save_roster_view(&self) {
        let Some(history) = self.history.as_ref() else {
            return;
        };
        let h = history.lock().unwrap();
        let _ = h.save_app_state(
            ROSTER_VIEW_HIDE_OFFLINE_KEY,
            if self.roster_hide_offline { "1" } else { "0" },
        );
        let groups: Vec<&str> = self.roster_collapsed.iter().map(String::as_str).collect();
        if let Ok(json) = serde_json::to_string(&groups) {
            let _ = h.save_app_state(ROSTER_VIEW_COLLAPSED_KEY, &json);
        }
    }

    /// F5 — скрыть оффлайн, F6 — свернуть/развернуть все группы.
    ///
    /// Возвращает `true`, когда клавиша съедена: вызывается до веток ввода и
    /// поиска, поэтому переключатели работают, в каком бы фокусе ни сидел
    /// пользователь. Остальные клавиши обязаны вернуться с `false`, иначе они
    /// исчезнут для чата.
    pub fn handle_roster_hotkey(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::F(5) => {
                self.toggle_roster_offline_visibility();
                true
            }
            KeyCode::F(6) => {
                self.toggle_all_roster_groups();
                true
            }
            _ => false,
        }
    }

    /// Left/Right/Enter, если каретка стоит на заголовке группы.
    ///
    /// Left сворачивает, Right разворачивает, Enter — переключает; уже в нужном
    /// состоянии клавиша съедается, но ничего не меняет (иначе Left на свёрнутой
    /// группе уронил бы фокус в строку ввода на глазах у пользователя). На
    /// контакте — `false`: там Enter по-прежнему открывает чат, а Left/Right
    /// живут своей жизнью.
    pub fn handle_group_header_key(&mut self, code: KeyCode) -> bool {
        let group = match crate::ui::roster_rows(self).get(self.roster_selected) {
            Some(crate::ui::RosterRow::Header(name)) => name.clone(),
            _ => return false,
        };
        let collapsed = self.roster_collapsed.contains(group.as_str());
        let want_collapsed = match code {
            KeyCode::Left => true,
            KeyCode::Right => false,
            KeyCode::Enter => !collapsed,
            _ => return false,
        };
        if want_collapsed != collapsed {
            self.toggle_roster_group(&group);
        }
        true
    }

    /// Ключ ростера под кареткой; `None` — если под ней заголовок или пусто.
    fn roster_selected_key(&self) -> Option<String> {
        match crate::ui::roster_rows(self)
            .into_iter()
            .nth(self.roster_selected)
        {
            Some(crate::ui::RosterRow::Contact(key)) => Some(key),
            _ => None,
        }
    }

    /// Перестроить список так, чтобы каретка осталась на человеке: сначала
    /// найти прежний контакт, потом ближайший видимый вниз от прежней позиции,
    /// затем вверх. Ориентироваться на номер строки нельзя — он как раз и
    /// поехал.
    fn park_roster_selection(&mut self, wanted: Option<&str>) {
        let rows = crate::ui::roster_rows(self);
        if rows.is_empty() {
            self.roster_selected = 0;
            self.roster_offset = 0;
            return;
        }
        let prev = self.roster_selected.min(rows.len() - 1);
        let is_contact = |i: usize| matches!(rows[i], crate::ui::RosterRow::Contact(_));
        self.roster_selected = rows
            .iter()
            .position(|row| match row {
                crate::ui::RosterRow::Contact(key) => Some(key.as_str()) == wanted,
                crate::ui::RosterRow::Header(_) => false,
            })
            .or_else(|| (prev..rows.len()).find(|&i| is_contact(i)))
            .or_else(|| (0..prev).rev().find(|&i| is_contact(i)))
            .unwrap_or(prev);
        self.clamp_roster_view();
    }

    /// Группа строки ростера под индексом: заголовок называет свою группу,
    /// контакт — ту, в которую он попадает по правилу [`crate::ui::roster_group_of`].
    /// Клавишам больше ничего не остаётся решать самим.
    pub fn roster_group_at(&self, idx: usize) -> Option<String> {
        match crate::ui::roster_rows(self).into_iter().nth(idx)? {
            crate::ui::RosterRow::Header(group) => Some(group),
            crate::ui::RosterRow::Contact(key) => self
                .roster
                .get(&key)
                .map(crate::ui::roster_group_of),
        }
    }

    /// Имена групп, которые сейчас есть в ростере, вместе с секцией без группы:
    /// «свернуть всё» обязано закрыть и её, иначе контакты вне групп висели бы
    /// незакрытыми.
    fn roster_group_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.roster.values().map(crate::ui::roster_group_of).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Список ростера перестроился (свернули группу, скрыли оффлайн) — каретка
    /// не имеет права остаться за краем списка.
    fn clamp_roster_view(&mut self) {
        let total = crate::ui::roster_rows(self).len();
        if total == 0 {
            self.roster_selected = 0;
            self.roster_offset = 0;
            return;
        }
        self.roster_selected = self.roster_selected.min(total - 1);
        let visible = self.roster_visible_height.get().max(1);
        if self.roster_selected < self.roster_offset {
            self.roster_offset = self.roster_selected;
        } else if self.roster_selected >= self.roster_offset + visible {
            self.roster_offset = self.roster_selected + 1 - visible;
        }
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

    /// Что из команд движка MAM должно уйти на провод (П.20).
    ///
    /// Начало обхода (`result.arm`) упаковывается в `StartMamWalk`: первая
    /// страница — тот же `RequestMam`, что ушёл бы и без обхода, а план остаётся
    /// в XMPP-задаче и сам просит следующие страницы на `<fin/>`, не дожидаясь
    /// GUI-петли. Продолжения того же обхода выкидываются: движок считает ход в
    /// тени тем же планом, значит любой его `RequestMam` при живом обходе —
    /// страница, которую соединение уже попросило.
    ///
    /// Дедупликация по курсору здесь не нужна (и была бы вредна): петля может
    /// отстать от провода на сколько угодно страниц, а при живом обходе все её
    /// продолжения провода касают одинаково.
    pub(crate) fn mam_wire_commands(
        &mut self,
        result: &mut crate::mam::MamResult,
    ) -> Vec<XmppCommand> {
        let mut out = Vec::new();
        if let Some(walker) = result.arm.take() {
            if let Some(i) = result
                .commands
                .iter()
                .position(|c| matches!(c, XmppCommand::RequestMam { .. }))
            {
                let first = result.commands.remove(i);
                if let XmppCommand::RequestMam { to, .. } = &first {
                    self.mam_walks.insert(to.to_bare().to_string());
                    out.push(XmppCommand::StartMamWalk {
                        to: to.clone(),
                        walker,
                        first: Box::new(first),
                    });
                } else {
                    out.push(first);
                }
            } else {
                tracing::warn!("MAM: движок обещал обход, но первой страницы не дал");
            }
        }
        // Станции живого обхода на провод не выходят: провод уже попросил эти
        // страницы сам. Снятый же обход (`mam_break_walk`, `mam_unwire`) ключ из
        // реестра убирает до этого места — одиночная страница проходит.
        result.commands.retain(|c| match c {
            XmppCommand::RequestMam { to, .. } => {
                !self.mam_walks.contains(&to.to_bare().to_string())
            }
            _ => true,
        });
        out.append(&mut result.commands);
        out
    }

    /// Одиночная страница поверх живого обхода (П.20): `/mam history` или
    /// страница по скроллу зовут одну станцию, а автомат на проводе тем временем
    /// продолжал бы прежний многостраничный поход, который больше никто не
    /// ждёт. Снимает обход и отдаёт команду отмены — её надо отправить до того,
    /// как уйдёт сама страница.
    pub(crate) fn mam_break_walk(&mut self, jid: &str) -> Option<XmppCommand> {
        let key = jid
            .parse::<Jid>()
            .map(|j| j.to_bare().to_string())
            .unwrap_or_else(|_| jid.to_string());
        self.mam_walks
            .remove(&key)
            .then(|| XmppCommand::CancelMamWalk { jid: key })
    }

    /// Команды результата MAM-движка на провод (П.20) — см.
    /// [`Self::mam_wire_commands`].
    fn send_mam_commands(&mut self, result: &mut crate::mam::MamResult) {
        let commands = self.mam_wire_commands(result);
        self.send_commands(commands);
    }

    /// Снять проводной обход (П.20), если движок кончил сессию раньше плана:
    /// автомат на проводе просил бы страницы, которые никому не нужны.
    /// `true` — автомат был жив, и вызывающий обязан послать
    /// [`XmppCommand::CancelMamWalk`] в свой канал (каналов два: `cmd_tx` у
    /// петли событий и локальный у `/`-команд).
    pub(crate) fn mam_unwire(&mut self, jid: &str) -> bool {
        // Ключ обхода — bare JID; сюда приходят и адреса с ресурсом (`/close`
        // берёт JID буфера как есть).
        let key = jid
            .parse::<Jid>()
            .map(|j| j.to_bare().to_string())
            .unwrap_or_else(|_| jid.to_string());
        self.mam_walks.remove(&key)
    }

    // ── App state persistence (status, mood) ────────────────────────

    /// Загрузить runtime-состояние из history (статус, настроение).
    /// Вызывается при старте, до запуска XMPP-клиента.
    pub fn load_state(&mut self) {
        let h = match self.history.as_ref() {
            Some(h) => h,
            None => return,
        };
        let h = h.lock().unwrap();

        // Статус
        if self.ui.status.save_on_exit {
            if let Ok(Some(show)) = h.load_app_state("status_show") {
                self.own_status_show = Some(show);
            } else if !self.ui.status.default_show.is_empty() {
                self.own_status_show = Some(self.ui.status.default_show.clone());
            }
            if let Ok(Some(text)) = h.load_app_state("status_text") {
                self.own_status_text = Some(text);
            } else if !self.ui.status.default_status.is_empty() {
                self.own_status_text = Some(self.ui.status.default_status.clone());
            }
        } else {
            if !self.ui.status.default_show.is_empty() {
                self.own_status_show = Some(self.ui.status.default_show.clone());
            }
            if !self.ui.status.default_status.is_empty() {
                self.own_status_text = Some(self.ui.status.default_status.clone());
            }
        }

        // Настроение
        if self.ui.mood.save_on_exit {
            if let Ok(Some(mood)) = h.load_app_state("mood") {
                self.own_mood = Some(mood);
            } else if !self.ui.mood.default_mood.is_empty() {
                let mood_display = if !self.ui.mood.default_mood_text.is_empty() {
                    format!("{} ({})", self.ui.mood.default_mood, self.ui.mood.default_mood_text)
                } else {
                    self.ui.mood.default_mood.clone()
                };
                self.own_mood = Some(mood_display);
            }
        } else if !self.ui.mood.default_mood.is_empty() {
            let mood_display = if !self.ui.mood.default_mood_text.is_empty() {
                format!("{} ({})", self.ui.mood.default_mood, self.ui.mood.default_mood_text)
            } else {
                self.ui.mood.default_mood.clone()
            };
            self.own_mood = Some(mood_display);
        }

        // Вид ростера. Порога `save_on_exit` у него нет: это раскладка окна, а
        // не анкетные данные — её не просят «сохранять при выходе», её просто
        // хотят застать на месте. Неразобранное значение оставляем как есть:
        // база общая, чужая запись не повод ни паниковать, ни угадывать.
        if let Ok(Some(value)) = h.load_app_state(ROSTER_VIEW_HIDE_OFFLINE_KEY) {
            self.roster_hide_offline = value == "1";
        }
        if let Ok(Some(json)) = h.load_app_state(ROSTER_VIEW_COLLAPSED_KEY) {
            if let Ok(groups) = serde_json::from_str::<Vec<String>>(&json) {
                self.roster_collapsed = groups.into_iter().collect();
            }
        }

        // Пустоты, которые сервер подтвердил в прошлый запуск. Реестр покрытия
        // движка живёт в памяти и с процессом умирает, поэтому без этой
        // пересадки мёртвый интервал после перезапуска спрашивался бы заново —
        // ровно та лишняя нагрузка на сервер, ради меток и заводилась.
        if let Ok(rows) = h.all_mam_gaps() {
            let mut by_jid: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
            for (jid, from, to) in rows {
                by_jid.entry(jid).or_default().push((from, to));
            }
            for (jid, ranges) in by_jid {
                self.mam_engine.set_coverage(&jid, ranges);
            }
        }
    }

    /// Сохранить runtime-состояние в history (статус, настроение).
    /// Вызывается при выходе.
    pub fn save_state(&self) {
        let h = match self.history.as_ref() {
            Some(h) => h,
            None => return,
        };
        let h = h.lock().unwrap();

        if self.ui.status.save_on_exit {
            if let Some(ref show) = self.own_status_show {
                let _ = h.save_app_state("status_show", show);
            }
            if let Some(ref text) = self.own_status_text {
                let _ = h.save_app_state("status_text", text);
            }
        }

        if self.ui.mood.save_on_exit {
            if let Some(ref mood) = self.own_mood {
                let _ = h.save_app_state("mood", mood);
            }
        }
    }

    /// Получить initial show для XMPP-клиента (из сохранённого состояния).
    pub fn initial_status_show(&self) -> Option<String> {
        self.own_status_show.clone()
    }

    /// Получить initial status text для XMPP-клиента.
    pub fn initial_status_text(&self) -> Option<String> {
        self.own_status_text.clone()
    }

    /// Получить initial mood для XMPP-клиента (имя mood).
    pub fn initial_mood_name(&self) -> Option<String> {
        self.own_mood.as_ref().map(|m| {
            // Отрезаем текст в скобках, если есть: "happy (feeling great)" → "happy"
            m.split_once(" (")
                .map(|(name, _)| name.to_string())
                .unwrap_or_else(|| m.clone())
        })
    }

    /// Получить initial mood text.
    pub fn initial_mood_text(&self) -> Option<String> {
        self.own_mood.as_ref().and_then(|m| {
            m.split_once(" (")
                .and_then(|(_, text)| text.strip_suffix(')').map(String::from))
        })
    }

    // ── File Transfer (HTTP Upload / IBB) ─────────────────────────────

    /// Строка события файлообмена: в Журнал (он лог записи) и, если взгляд
    /// смотрит не в него, ещё раз — в текущий буфер. Иначе `⚠` о провале
    /// загрузки, которую пользователь только что заказал командой в этом чате,
    /// уходит за край экрана: на Prosody `/upload` выглядел вечным зависанием
    /// (прогон 2026-12-23), хотя честная стрка была написана в Status.
    fn push_ft_notice(&mut self, line: String) {
        self.buffers.push_message(0, line.clone());
        let here = self.buffers.active_index();
        if here != 0 {
            self.buffers.push_message(here, line);
        }
    }

    /// Обработать событие файлообмена.
    fn handle_ft_event(&mut self, event: crate::xep_0363::FtEvent) {
        let status_idx = 0;
        match event {
            crate::xep_0363::FtEvent::UploadSlotFailed { id, error } => {
                self.push_ft_notice(format!("⚠ Upload slot request failed (id={id}): {error}"));
            }
            crate::xep_0363::FtEvent::UploadComplete { id, get_url, peer } => {
                self.buffers.push_message(
                    status_idx,
                    format!("✓ Upload complete (id={id}): {get_url}"),
                );

                // Если указан peer — отправляем ссылку через XEP-0066 Out-of-Band Data
                let jid = peer.clone().or_else(|| {
                    self.current_target
                        .clone()
                        .and_then(|t| t.parse::<xmpp_parsers::jid::Jid>().ok())
                });

                if let (Some(cmd_tx), Some(to)) = (self.cmd_tx.as_ref(), jid) {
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
                    msg.bodies
                        .insert(xmpp_parsers::message::Lang::default(), body.clone());
                    match oob_xml.parse::<minidom::Element>() {
                        Ok(oob_el) => msg.payloads.push(oob_el),
                        // Ссылка уйдёт хотя бы телом, но молчать нельзя: без
                        // OOB-элемента её не увидят как ссылку клиенты, знающие
                        // XEP-0066, а причиной будет наша сборка станции.
                        Err(e) => {
                            tracing::warn!("OOB-элемент не собрался ({e}): {oob_xml}");
                        }
                    }
                    let _ = cmd_tx.send(XmppCommand::SendStanza(msg.into()));

                    // Показываем в локальном чате
                    let echo = format!("📁 sent file: {get_url}");
                    let buf_idx = self.buffers.get_or_create_chat(&target_jid);
                    let ts = self.now_formatted();
                    self.buffers
                        .push_message(buf_idx, format!("[{ts}] <me> {echo}"));
                }
            }
            crate::xep_0363::FtEvent::UploadFailed { id, error } => {
                self.push_ft_notice(format!("⚠ Upload failed (id={id}): {error}"));
            }
            crate::xep_0363::FtEvent::UploadServiceDiscovered {
                service,
                max_file_size,
            } => {
                // Лимит компонента запоминаем: `/upload` сверяет файл с более
                // тесным из двух границ, а без этого числа о лимите сервера
                // клиент знает ровно до первой попытки — слот запрошен, PUT
                // отвергнут, файл уже в памяти.
                self.upload_component_limit = max_file_size;
                let size_msg = match max_file_size {
                    Some(s) => format!(", max file size: {} bytes ({} MiB)", s, s / 1_048_576),
                    None => String::new(),
                };
                self.buffers.push_message(
                    status_idx,
                    format!("📁 Upload service: {service}{size_msg}"),
                );
            }
            crate::xep_0363::FtEvent::UploadServiceDiscoveryFailed { error } => {
                self.buffers.push_message(
                    status_idx,
                    format!("⚠ Upload service discovery failed: {error}"),
                );
            }
            crate::xep_0363::FtEvent::IbbSessionOpened {
                sid,
                from,
                block_size,
            } => {
                self.buffers.push_message(
                    status_idx,
                    format!(
                        "📁 IBB session opened with {from} (sid={sid}), block-size={block_size}"
                    ),
                );
            }
            crate::xep_0363::FtEvent::IbbData {
                sid,
                seq,
                received,
                total,
            } => {
                let total_str = total.map(|t| format!(" / {t}")).unwrap_or_default();
                self.buffers.push_message(
                    status_idx,
                    format!("📁 IBB {sid}: chunk {seq} ({received}{total_str} bytes)"),
                );
            }
            crate::xep_0363::FtEvent::IbbSessionClosed { sid, from, data } => {
                self.buffers.push_message(
                    status_idx,
                    format!(
                        "📁 IBB session closed (sid={sid}) from {from}, {} bytes received",
                        data.len()
                    ),
                );
            }
            crate::xep_0363::FtEvent::IbbSessionFailed { sid, error } => {
                // Отказ по конфигу случается до `<open/>`: пустой sid в
                // скобках только затмевает причину.
                let tag = if sid.is_empty() {
                    String::new()
                } else {
                    format!(" (sid={sid})")
                };
                self.buffers
                    .push_message(status_idx, format!("⚠ IBB session failed{tag}: {error}"));
            }
            crate::xep_0363::FtEvent::IbbSent { sid, peer } => {
                self.buffers.push_message(
                    status_idx,
                    format!("✓ IBB transfer complete (sid={sid}) to {peer}"),
                );
            }
            crate::xep_0363::FtEvent::UploadPutStarted { id } => {
                self.buffers
                    .push_message(status_idx, format!("📤 Uploading (id={id})…"));
            }
            crate::xep_0363::FtEvent::S5bProxyDiscovered { jid, host, port } => {
                self.buffers.push_message(
                    status_idx,
                    format!("📁 SOCKS5 proxy ready: {jid} ({host}:{port})"),
                );
            }
            crate::xep_0363::FtEvent::S5bProxyNotFound { error } => {
                self.buffers
                    .push_message(status_idx, format!("⚠ No SOCKS5 proxy found: {error}"));
            }
            crate::xep_0363::FtEvent::S5bOfferAccepted { sid, peer, used } => {
                self.buffers.push_message(
                    status_idx,
                    format!("📤 S5B offer accepted by {peer} via {used} (sid={sid})…"),
                );
            }
            crate::xep_0363::FtEvent::S5bActivated { sid } => {
                self.buffers
                    .push_message(status_idx, format!("📤 S5B tunnel open (sid={sid})"));
            }
            crate::xep_0363::FtEvent::S5bSent { sid, peer, bytes } => {
                self.buffers.push_message(
                    status_idx,
                    format!("✓ S5B transfer complete (sid={sid}) to {peer}, {bytes} bytes"),
                );
            }
            crate::xep_0363::FtEvent::S5bFailed { sid, step, error } => {
                let tag = sid.map(|s| format!(" (sid={s})")).unwrap_or_default();
                self.buffers.push_message(
                    status_idx,
                    format!("⚠ S5B transfer failed{tag} at {step}: {error}"),
                );
            }
            crate::xep_0363::FtEvent::S5bRecvStarted { sid, from } => {
                self.buffers.push_message(
                    status_idx,
                    format!("📥 S5B incoming file from {from} (sid={sid})…"),
                );
            }
            crate::xep_0363::FtEvent::S5bRecvComplete {
                sid,
                from,
                path,
                bytes,
            } => {
                self.buffers.push_message(
                    status_idx,
                    format!("✓ S5B file from {from} saved to {path} ({bytes} bytes, sid={sid})"),
                );
            }
            crate::xep_0363::FtEvent::StatusReport {
                pending_slots,
                ibb_sessions,
                upload_service,
                max_file_size,
                s5b_proxy,
            } => {
                let svc = upload_service.as_deref().unwrap_or("(none)");
                let max = match max_file_size {
                    Some(s) if s >= 1_048_576 => format!("{} MiB", s / 1_048_576),
                    Some(s) => format!("{s} bytes"),
                    None => "(unknown)".into(),
                };
                self.buffers.push_message(
                    status_idx,
                    format!("📁 File Transfer status — service: {svc}, max: {max}"),
                );
                self.buffers
                    .push_message(status_idx, format!("   Pending uploads: {pending_slots}"));
                if ibb_sessions.is_empty() {
                    self.buffers
                        .push_message(status_idx, "   IBB sessions: none".into());
                } else {
                    for sid in &ibb_sessions {
                        self.buffers
                            .push_message(status_idx, format!("   IBB session: {sid}"));
                    }
                }
                let proxy = s5b_proxy.as_deref().unwrap_or("(none)");
                self.buffers
                    .push_message(status_idx, format!("   SOCKS5 proxy: {proxy}"));
            }
        }
    }

    // ── Поиск по буферу (Ctrl+F) ──────────────────────────────────────

    /// Выйти из режима поиска, сбросить состояние.
    pub(crate) fn exit_search(&mut self) {
        if self.search_active {
            self.search_active = false;
            self.search_query.clear();
            self.search_matches.clear();
            self.search_match_pos = None;
            self.search_pending = false;
            self.search_last_edit = None;
        }
    }

    /// Начать поиск по активному буферу с готовым запросом. Тот же путь, что у
    /// Ctrl+F, только запрос известен заранее: пункт меню ищет по нику, а не по
    /// тому, что человек наберёт с клавиатуры. Пустая строка — обычное окно
    /// поиска, как по Ctrl+F.
    pub fn begin_search(&mut self, query: &str) {
        self.search_active = true;
        self.search_query = query.to_string();
        self.search_matches.clear();
        self.search_match_pos = None;
        self.rebuild_search_matches();
    }

    /// Процитировать последнее сообщение в активном буфере: вставить
    /// `> @sender: body` в поле ввода — той же дорогой, что и пункт «Quote»
    /// контекстного меню (две дороги к одной цитате разъехались бы: одна
    /// вставляла цитату в середину набора, другая с новой строки).
    pub fn quote_last_message(&mut self) {
        let msgs = &self.buffers.active().messages;
        // Ищем последнее сообщение вида «[чч:мм] <sender> body»
        let last_chat = msgs
            .iter()
            .rev()
            .find(|line| {
                line.len() > 8
                    && line.as_bytes().starts_with(b"[")
                    && line.as_bytes()[6] == b']'
                    && line.as_bytes()[7] == b' '
                    && line.as_bytes().get(8) == Some(&b'<')
            })
            .cloned();
        match last_chat {
            // Разбирает строка — цитируем отправителя и тело; не разбирается
            // («[12:34] тема конференции») — цитируем весь текст без метки.
            Some(line) => match crate::ui::chat_line(&line) {
                Some(parts) => self.quote_message(Some(parts.sender), parts.body),
                None => self.quote_message(None, line_text(&line)),
            },
            None => {
                let status_idx = 0;
                self.buffers.push_message(
                    status_idx,
                    "ℹ Nothing to quote — no messages in this buffer".into(),
                );
            }
        }
    }

    /// Вставить цитату, начав с новой строки и оставив каретку на пустой строке
    /// после неё: до 2026-12-22 цитата вставлялась в середину того, что уже
    /// напечатано, и отвечать на неё пришлось бы руками перенося каретку.
    fn quote_into_input(&mut self, quoted: String) {
        self.input.move_cursor(CursorMove::Bottom);
        if !self.input.is_empty() {
            self.input.insert_str("\n");
        }
        self.input.insert_str(&quoted);
        self.input.insert_str("\n");
    }

    /// Процитировать сообщение: `> @отправитель: тело`, `> @отправитель`, если
    /// тела нет, и `> тело`, когда отправитель не подписан (служебная строка).
    pub fn quote_message(&mut self, sender: Option<&str>, body: &str) {
        let body = body.trim();
        let quoted = match sender {
            Some(sender) if !sender.is_empty() && !body.is_empty() => {
                format!("> @{sender}: {body}")
            }
            Some(sender) if !sender.is_empty() => format!("> @{sender}"),
            _ => format!("> {body}"),
        };
        self.quote_into_input(quoted);
    }

    /// Вставить упоминание в конец строки ввода — публичный ответ в комнате там,
    /// где личного адреса участника сервер не раскрыл.
    pub fn insert_mention(&mut self, nick: &str) {
        self.input.move_cursor(CursorMove::Bottom);
        if !self.input.is_empty() {
            self.input.insert_str(" ");
        }
        self.input.insert_str(format!("@{nick} "));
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
                msg.as_bytes()
                    .windows(q_bytes.len())
                    .any(|w| w.eq_ignore_ascii_case(q_bytes))
                    || line_text(msg)
                        .as_bytes()
                        .windows(q_bytes.len())
                        .any(|w| w.eq_ignore_ascii_case(q_bytes))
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
        let Some(pos) = self.search_match_pos else {
            return;
        };
        let Some(&msg_idx) = self.search_matches.get(pos) else {
            return;
        };
        // Позиционируем так, чтобы msg_idx оказался внизу видимого окна.
        let len = self.buffers.active().messages.len();
        let scroll = len.saturating_sub(msg_idx + 1);
        self.buffers.active_mut().set_scroll(scroll);
    }

    /// Перейти к следующему совпадению.
    fn search_next_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let pos = self.search_match_pos.map_or(0, |p| {
            if p + 1 < self.search_matches.len() {
                p + 1
            } else {
                0
            }
        });
        self.search_match_pos = Some(pos);
        self.scroll_to_match();
    }

    /// Как выглядит строка совпадения в буфере поиска — ровно тем форматом,
    /// каким её пишет `XmppEvent::SearchResult` (писатель зовёт эту же
    /// функцию), иначе матчер и писатель разъедутся.
    fn search_line(&self, item: &crate::history::SearchResultItem) -> String {
        let dir = match item.direction {
            crate::history::Direction::Incoming => "→",
            crate::history::Direction::Outgoing => "←",
        };
        format!("  {dir} [{}] {}", self.format_stamp(item.timestamp), item.body)
    }

    /// Набрана ли в поле ввода слэш-команда. Нужна навигационному Enter —
    /// прыжку по строке hotlist-а, незнакомцев или выдачи `/search`: пустое
    /// поле означает «человек листает», а `/close`, `/copy` и следующий
    /// `/search` он набирает, глядя ровно на эту выдачу. Раньше перехват
    /// случался при любом состоянии поля, и пока под серединой панели стояла
    /// строка-совпадение (в выдаче их десятки), Enter прыгал вместо исполнения
    /// команды — вкладка выдачи оставалась без способа закрыться (Ш30).
    pub(crate) fn command_pending(&self) -> bool {
        self.input
            .lines()
            .first()
            .map(|line| line.trim_start().starts_with('/'))
            .unwrap_or(false)
    }

    /// Найти элемент поискового результата, к которому относится строка буфера
    /// `line` — или ближайшая к ней строка совпадения (вниз, затем вверх):
    /// якорем бывает середина панели, а там стоит заголовок группы или пустая
    /// строка между результатами.
    ///
    /// Строка сверяется целиком, а не вырезанным из неё телом: время в ней
    /// настраиваемое (`format_stamp`), и однажды найденный разделитель `": "`
    /// между временем и телом не встречался в отформатированной строке никогда
    /// (`[00:16]` либо RFC 3339 — двоеточие всегда склеено с цифрами). Поиск
    /// давал `None` на любом результате, и Enter в поисковом буфере не открывал
    /// ничего.
    pub fn search_item_at_line(&self, line: usize) -> Option<(String, i64)> {
        let active = self.buffers.active();
        let items = self.search_result_items.get(&self.buffers.active)?;
        let anchor = line.min(active.messages.len().saturating_sub(1));

        for abs in (anchor..active.messages.len()).chain((0..anchor).rev()) {
            let msg = &active.messages[abs];
            if !(msg.starts_with("  →") || msg.starts_with("  ←")) {
                continue;
            }
            if let Some(item) = items.iter().find(|item| self.search_line(item) == *msg) {
                return Some((item.jid_remote.clone(), item.timestamp));
            }
        }
        None
    }

    /// Буфер, на который указывает `line`-я строка hotlist-вкладки, или `None`,
    /// если строка никуда не ведёт (заглушка «непрочитанного нет») либо активен
    /// другой буфер.
    ///
    /// Адресаты лежат в `BufferManager::hotlist_targets` параллельно строкам, а
    /// не выковыриваются из текста: строку пишет `hotlist_entry`, и разбор
    /// собственной форматированной строки означал бы, что правка формата
    /// разорвала бы переход молча. Индекс возвращается по `Buffer::id`:
    /// `remove` сдвигает вкладки правее удалённой, идентификатор — нет.
    pub fn hotlist_target_at(&self, line: usize) -> Option<usize> {
        if self.buffers.active().kind != crate::buffer::BufferKind::Hotlist {
            return None;
        }
        let id = *self.buffers.hotlist_targets.get(line)?;
        self.buffers.buffers.iter().position(|b| b.id == id)
    }

    /// Куда ведёт `line`-я строка вкладки незнакомцев — голый JID собеседника
    /// (`None` для любой другой вкладки и для строки за концом списка).
    pub fn stranger_jid_at(&self, line: usize) -> Option<&str> {
        if self.buffers.active().kind != crate::buffer::BufferKind::Strangers {
            return None;
        }
        self.buffers.strangers_targets.get(line).map(String::as_str)
    }

    /// Открыть чат с незнакомцем: завести буфер, перейти в него, убрать
    /// собеседника из списка. Накопленные реплики появятся сами — чат пуст, и
    /// активация подтянет их из истории (`load_history_if_empty`).
    pub fn open_stranger_chat(&mut self, jid: &str) {
        crate::strangers::forget(&mut self.strangers, jid);
        // Список пересобирается ДО заведения чата: опустев, он снимает свой
        // ярлык через `remove`, а тот сдвигает индексы правее на шаг. Индекс,
        // взятый до снятия, оказывался за концом списка, где `activate` молчит
        // — человек оставался смотреть в прежнюю вкладку, хотя ярлык чата и
        // ввод уже переехали на незнакомца (живая симуляция 2026-12-23).
        self.refresh_strangers_view();
        let idx = self.buffers.get_or_create_chat(jid);
        self.activate_buffer(idx);
        self.current_target = Some(jid.to_string());
        self.focus = FocusTarget::Input;
    }

    /// Пересобрать вкладку незнакомцев из `self.strangers`: список — вид, а не
    /// хранилище, поэтому он строится заново целиком, как hotlist.
    pub fn refresh_strangers_view(&mut self) {
        let sorted = crate::strangers::sorted(&self.strangers);
        let targets: Vec<String> = sorted.iter().map(|p| p.jid.clone()).collect();
        let lines: Vec<String> = sorted
            .iter()
            .map(|p| crate::strangers::stranger_line(p, &self.format_stamp(p.stamp)))
            .collect();
        if sorted.is_empty() {
            self.buffers.refresh_strangers(Vec::new(), Vec::new());
            return;
        }
        // Буфер заводится здесь, а не в менеджере: у менеджера нет ни текста,
        // ни порядка, ни понимания, что «пусто» значит «вкладки нет».
        if self
            .buffers
            .buffers
            .iter()
            .all(|b| b.kind != crate::buffer::BufferKind::Strangers)
        {
            self.buffers
                .add(crate::buffer::BufferKind::Strangers, None, "Strangers".into());
        }
        self.buffers.refresh_strangers(lines, targets);
    }

    /// Припарковать живую реплику того, кого нет в ростере: собеседник в список,
    /// текст — в историю (её пишет воркер соединения, до приложения станция
    /// доходит уже сохранённой).
    pub fn park_stranger(&mut self, key: &str, body: &str) {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        crate::strangers::park(&mut self.strangers, key, body, now);
        self.refresh_strangers_view();
        tracing::debug!("Незнакомец {key} припаркован, вкладка чата не заведена");
    }

    /// Прыгнуть в чат по результату поиска: активировать буфер контакта,
    /// прокрутить к найденному сообщению, переключить фокус на ввод.
    fn jump_to_search_result(&mut self, jid_remote: &str, timestamp: i64) {
        let buf_idx = self.buffers.get_or_create_chat(jid_remote);
        self.activate_buffer(buf_idx);

        // Пытаемся найти сообщение в буфере по timestamp
        if let Some(pos) = self.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .rposition(|s| *s == Some(timestamp))
        {
            // Позиционируем так, чтобы сообщение оказалось внизу окна.
            let len = self.buffers.buffers[buf_idx].messages.len();
            self.buffers.buffers[buf_idx].set_scroll(len.saturating_sub(pos + 1));
        }

        self.focus = FocusTarget::Input;
    }

    /// Перейти к предыдущему совпадению.
    fn search_prev_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let pos = self
            .search_match_pos
            .map_or(self.search_matches.len() - 1, |p| {
                if p > 0 {
                    p - 1
                } else {
                    self.search_matches.len() - 1
                }
            });
        self.search_match_pos = Some(pos);
        self.scroll_to_match();
    }

    // ── Copy mode ─────────────────────────────────────────────────────────

    /// Войти в режим копирования: сбросить выделение, установить флаг.
    /// Курсор устанавливается при первом движении (нужен экран).
    pub fn enter_copy_mode(&mut self) {
        self.copy_mode = true;
        self.copy_selection.clear();
        self.copy_cursor = None;
        self.focus = FocusTarget::Input; // курсор на чат
    }

    /// Выйти из режима копирования.
    pub fn exit_copy_mode(&mut self) {
        self.copy_mode = false;
        self.copy_selection.clear();
        self.copy_cursor = None;
    }

    /// Переместить курсор copy mode на delta шагов (±1).
    /// Автоскролл делает вызывающий (ему нужен screen).
    fn move_copy_cursor(&mut self, delta: isize) {
        let Some(cur) = self.copy_cursor else { return };
        let len = self.buffers.active().messages.len();
        if len == 0 {
            self.copy_cursor = None;
            return;
        }
        let max = len.saturating_sub(1);
        self.copy_cursor = Some(if delta > 0 {
            (cur + delta as usize).min(max)
        } else {
            cur.saturating_sub((-delta) as usize)
        });
    }

    /// Убедиться, что copy_cursor виден, и если нет — покрутить.
    /// Если курсор ещё не установлен (None), ставит его на верхнее видимое
    /// сообщение. Вызывается после move_copy_cursor или при первом j/k.
    pub fn ensure_copy_cursor_visible(&mut self, screen: &Screen) {
        let height = screen.chat_inner.height as usize;
        let buf = self.buffers.active();
        if buf.messages.is_empty() {
            self.copy_cursor = None;
            return;
        }
        let (start, _end) = buf.visible_window(height);

        // Если курсор ещё не был установлен — ставим на верхнее видимое
        let cur = self.copy_cursor.unwrap_or(start);
        self.copy_cursor = Some(cur);

        let buf = self.buffers.active();
        let (start, end) = buf.visible_window(height);

        if cur < start {
            // Курсор выше окна — крутим в историю
            scroll_chat(self, screen, (start - cur) as isize);
        } else if cur >= end {
            // Курсор ниже окна — крутим к новым
            scroll_chat(self, screen, -((cur - end + 1) as isize));
        }
    }

    /// Переключить выделение текущего сообщения (под курсором-строкой).
    pub fn toggle_copy_selection(&mut self, msg_idx: usize) {
        if !self.copy_selection.remove(&msg_idx) {
            self.copy_selection.insert(msg_idx);
        }
    }

    /// Скопировать все выбранные сообщения в буфер обмена.
    /// `formatted` — если true, markdown-разметка удаляется (чистый текст);
    /// если false — копируется как есть. Возвращает итог: вызывающий обязан
    /// сказать его вслух, «✓ Скопировано» при непонятом терминалом OSC 52 было
    /// обещанием, а не фактом.
    pub fn copy_selected(&self, formatted: bool) -> Result<CopiedVia, String> {
        let buf = self.buffers.active();
        let mut parts: Vec<&str> = self
            .copy_selection
            .iter()
            .filter_map(|&idx| buf.messages.get(idx).map(|s| s.as_str()))
            .collect();
        parts.sort_by_key(|s| {
            // Сортируем по положению в буфере (индексы уже отфильтрованы)
            buf.messages
                .iter()
                .position(|m| m.as_str() == *s)
                .unwrap_or(usize::MAX)
        });
        let text = parts.join("\n---\n");
        if text.is_empty() {
            return Err("nothing selected".to_string());
        }
        let text = if formatted {
            strip_markdown(&text)
        } else {
            text
        };
        copy_to_clipboard(&text)
    }

    /// Закрыть буфер и не оставить состояния, которое относится к прежней
    /// переписке.
    ///
    /// `BufferManager::remove` правит `active` сам: закрыл активную вкладку —
    /// индекс остаётся прежним числом и начинает указывать на соседа (а если
    /// вкладка была последней — сжимается на неё же с конца). Поиск Ctrl+F
    /// держит индексы строк того разговора, по которому считался, и после
    /// такого переезда подсвечивал чужие строки, врал счётчику «N/M» в статусе
    /// и уводил Enter'ом к строке, которой в открытом разговоре нет.
    ///
    /// Правило то же, что у [`App::activate_buffer`]: сменилась видимая
    /// переписка — поиск выходит из режима. Закрыли **чужую** вкладку —
    /// видимая осталась прежней, и состояние поиска честно живёт дальше:
    /// гасить его на любое удаление значило бы выбрасывать человека из поиска
    /// из-за уборки вкладок.
    ///
    /// Сверяется `Buffer::id`, а не индекс: удаление вкладки слева сдвигает
    /// индексы, не трогая сам разговор.
    ///
    /// Цель отправки (`current_target`) едет за видимой перепиской тем же ходом,
    /// что и у [`App::activate_buffer`]: закрыл активный чат — экран уже показывает
    /// соседа, и набранное должно уходить ему, а не вкладке, которой больше нет.
    pub fn close_buffer(&mut self, idx: usize) -> bool {
        let visible_before = self.buffers.active().id;
        let removed = self.buffers.remove(idx);
        if removed && self.buffers.active().id != visible_before {
            self.exit_search();
            self.current_target = self.buffers.active().jid.clone();
        }
        removed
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
        // Всегда пытаемся обновить ленту из MAM-архива. Запросы двух родов
        // и они исключают друг друга:
        //   * если внутри загруженного окна осталась пустота (локальная
        //     история старше, чем страница, сервер спрашивал про неё ровно
        //     столько, сколько доказано ответами) — `FillGaps` по этой
        //     пустоте;
        //   * иначе — `Latest`: свежая страница архива.
        // Раньше `FillGaps` жил этажом ниже `Latest` под guard'ом
        // `!has_session`, но `Latest` несколькими строками выше уже открыл
        // сессию, а после любого финиша вход закрывал `is_exhausted`: ветка
        // была мертва, и про локальную пустоту сервер не спрашивал никто.
        //
        // Оба запроса адресны ровно в эту вкладку: `jid` и `groupchat` взяты
        // из неё, а личный чат сервер фильтрует ещё и по `with` — архив
        // собеседника, которого не просили, сюда не приедет (П.5).
        if let Some(ref jid) = jid {
            if let Ok(to) = jid.parse::<Jid>() {
                let jid_key = to.to_bare().to_string();
                let groupchat = self.buffers.buffers[idx].kind == BufferKind::Muc;
                // Метки пустоты, подтверждённой сервером, — часть ленты: их
                // надо показать до того, как мы решаем, есть ли где дыра. Сами
                // они дыру не образуют (строка без метки времени), так что
                // порядок с проверкой ниже не спорит.
                self.render_gap_markers(idx, &jid_key);
                let session_free = !self.mam_engine.has_session(&jid_key)
                    && !self.mam_engine.is_exhausted(&jid_key);
                let mut hole = None;
                let gap_days = self.mam_engine.config().gap_fill_days;
                if session_free && gap_days > 0 {
                    let threshold = (gap_days as i64) * 86_400;
                    hole = self.buffers.buffers[idx]
                        .window_hole(threshold)
                        .filter(|(bottom, top)| {
                            !self.mam_engine.is_covered(&jid_key, *bottom, *top)
                        });
                }
                if let Some((bottom, _top)) = hole {
                    // Обход пустоты сегментами от текущего момента до её
                    // нижней границы: первый сегмент догоняет ленту до `now`,
                    // то есть заменяет собой `Latest`.
                    let now = time::OffsetDateTime::now_utc().unix_timestamp();
                    let result = self.mam_engine.handle_command(MamUserCmd::FillGaps {
                        jid: to,
                        oldest: bottom,
                        now,
                        groupchat,
                    });
                    let mut result = result;
                    self.send_mam_commands(&mut result);
                    for event in &result.events {
                        if let MamEvent::Progress { message, .. }
                        | MamEvent::Complete { message, .. } = event
                        {
                            active_chat_log_mut(self).push(message.clone());
                        }
                    }
                } else if session_free {
                    // Одиночная страница поверх живого похода: сначала снять
                    // проводной автомат, иначе он продолжит прежний обход.
                    if let Some(cancel) = self.mam_break_walk(&to.to_string()) {
                        self.send_commands(vec![cancel]);
                    }
                    let mut result = self.mam_engine.handle_command(MamUserCmd::Latest {
                        jid: to,
                        until: None,
                        groupchat,
                    });
                    self.send_mam_commands(&mut result);
                }
            }
        }
        // Автоподгрузка по временному диапазону, если настроено
        if self.ui.history_auto_load_minutes > 0 {
            if let Some(ref jid) = self.buffers.buffers.get(idx).and_then(|b| b.jid.clone()) {
                self.load_history_since(idx, jid, self.ui.history_auto_load_minutes);
            }
        }
    }

    /// Начать (или вызвать) личный разговор с участником комнаты: клик по
    /// строке участников и Enter идут одной дорогой.
    ///
    /// Адрес диктует то, что раскрыл сервер: видимый `<item/jid>` — голая
    /// половина, доставка придёт даже оффлайн, а разговор продолжит уже
    /// открытую переписку с этим человеком (история ключуется голым JID);
    /// JID скрыт — `room/nick`: служба ретранслирует личное сообщение
    /// оккупанту (XEP-0045 §7.5), а `conversation_key` вернёт по ответу ровно
    /// тот же полный JID, то есть в этот же буфер.
    pub fn open_occupant_chat(&mut self, room: &str, occ: &Occupant) {
        let addr = match occ.jid.as_deref() {
            Some(jid) => {
                let bare = crate::xmpp::bare_key(jid);
                if bare.is_empty() {
                    format!("{room}/{}", occ.nick)
                } else {
                    bare
                }
            }
            None => format!("{room}/{}", occ.nick),
        };
        if addr == crate::xmpp::bare_key(&self.jid) {
            active_chat_log_mut(self).push(format!("→ {} is yourself", occ.nick));
            return;
        }
        let buf_idx = self.buffers.get_or_create_chat(&addr);
        self.activate_buffer(buf_idx);
        active_chat_log_mut(self).push(format!("→ Target set to {addr}"));
    }

    /// Открыть разговор с контактом ростера по его ключу — одна дорога для
    /// клика мышью, Enter в ростере и пункта контекстного меню. До 2026-12-22
    /// клик и Enter открывали разговор каждым своим копипастом, и разошлись бы
    /// они на первом же отличии (клик не трогал фокус, Enter трогал — здесь
    /// фокус не трогает никто, это решение вызывающей стороны).
    ///
    /// `false` — контакта больше нет: его успели удалить, пока меню висело
    /// открытым. Врать под пунктом «Open chat» отказом не будем — пункт при
    /// исчезновении контакта просто теряет смысл, а вызывающая сторона обязана
    /// сказать об этом вслух.
    pub fn open_roster_contact(&mut self, key: &str) -> bool {
        let Some(jid) = self.roster.get(key).map(|entry| entry.jid.clone()) else {
            return false;
        };
        let buf_idx = self.buffers.get_or_create_chat(&jid);
        self.activate_buffer(buf_idx);
        active_chat_log_mut(self).push(format!("→ Target set to {jid}"));
        true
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

    /// Ключи уже показанных в буфере строк для дедупа с архивом.
    ///
    /// Два набора, а не один: строка с меткой времени сопоставляется **со своим
    /// штампом** (`seen_stamped`), строка без метки — только по паре
    /// `(sender, body)` (`seen_live`). Раньше все строки хешировались с
    /// нулевой заглушкой вместо штампа, и второй «ок» из архива молча
    /// пропадал, если человек два раза написал «ок» в живой сессии.
    ///
    /// Разбор — один на весь клиент (`ui::line_to_message_key`); раньше здесь
    /// был своя копия формата, разошедшаяся с рендером.
    fn seen_message_keys(buf: &crate::buffer::Buffer) -> SeenKeys {
        let mut live: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        let mut stamped: std::collections::HashSet<(String, String, i64)> =
            std::collections::HashSet::new();
        for (i, line) in buf.messages.iter().enumerate() {
            let Some((sender, body)) = crate::ui::line_to_message_key(line) else {
                continue;
            };
            match buf.stamps.get(i).copied().flatten() {
                Some(ts) => stamped.insert((sender, body, ts)),
                None => live.insert((sender, body)),
            };
        }
        (live, stamped)
    }

    /// Строка-маркер пустоты — `· · · 12:03 → 14:57 · нет данных`.
    ///
    /// Метки времени у строки НЕТ сознательно: датированная строка внутри
    /// пустоты разрезала бы её пополам, и `window_hole` искала бы дыру уже по
    /// частям — то есть отправляла бы запрос туда, где метка как раз и
    /// запретила спрашивать. Время в тексте — только для человека.
    fn gap_marker_line(&self, from: i64, to: i64) -> String {
        format!(
            "{}{} → {} · нет данных",
            crate::buffer::GAP_MARKER_PREFIX,
            self.format_stamp(from),
            self.format_stamp(to)
        )
    }

    /// Перерисовать метки пустоты разговора по базе: снять прежние, вставить
    /// актуальные. Одна функция на три случая — старт (метки пережили
    /// перезапуск), свежая подтверждённая пустота и `--force` (часть меток
    /// снята): частичный разбор расходился бы с базой ровно там, где диапазоны
    /// слились в один или умерли.
    pub(crate) fn render_gap_markers(&mut self, buf_idx: usize, jid: &str) {
        let Some(history) = self.history.clone() else {
            return;
        };
        let ranges = match history::lock_history(&history) {
            Some(h) => h.mam_gaps(jid).unwrap_or_default(),
            None => return,
        };
        self.buffers.buffers[buf_idx].strip_gap_markers();
        for (from, to) in ranges {
            let line = self.gap_marker_line(from, to);
            // Ориентир — ВЕРХ дыры: строки старше интервала должны остаться
            // над маркером, строки новее — под ним.
            let pos = self.buffers.buffers[buf_idx].find_insert_pos(to);
            self.buffers.buffers[buf_idx].insert_at(pos, line, None);
        }
    }

    /// `--force`: снять метки пустоты, пересекающиеся с `[from, to]`, и вернуть
    /// их число.
    ///
    /// Снимать надо ДО запроса. Движок отбраковывает покрытые сегменты по тому
    /// же реестру, поэтому с целыми метками флаг не сделал бы ничего; а маркер
    /// в ленте обязан уйти до ответа, иначе «нет данных» осталось бы висеть над
    /// приехавшими строками. Что снова окажется пустым, отметится заново —
    /// метку ставит подтверждение сервера, а не флаг.
    pub(crate) fn forget_mam_gaps(&mut self, jid: &str, from: i64, to: i64) -> usize {
        let mut removed = 0usize;
        let mut rest: Vec<(i64, i64)> = Vec::new();
        if let Some(history) = self.history.clone() {
            if let Some(h) = history::lock_history(&history) {
                removed = h.drop_mam_gaps_in(jid, from, to).unwrap_or(0);
                rest = h.mam_gaps(jid).unwrap_or_default();
            }
        }
        // Реестр чистится и без базы: подтверждение живёт не только в ней, а
        // `--force` обещает переспрос, а не «переспросить, если есть БД».
        self.mam_engine.set_coverage(jid, rest);
        if let Some(buf_idx) = self.buffers.find_by_jid(jid) {
            self.render_gap_markers(buf_idx, jid);
        }
        removed
    }

    pub(crate) fn load_history_since(&mut self, buf_idx: usize, jid: &str, minutes: u64) {
        let history = match self.history {
            Some(ref h) => h,
            None => return,
        };
        let now_ts = time::OffsetDateTime::now_utc().unix_timestamp();
        let until = if self.buffers.buffers[buf_idx].messages.is_empty() {
            now_ts
        } else {
            history::lock_history(history)
                .and_then(|h| h.recent_with_offset(jid, 1, 0).ok())
                .and_then(|msgs| msgs.first().map(|m| m.timestamp))
                .unwrap_or(now_ts)
        };
        let since = until.saturating_sub((minutes * 60) as i64);
        let limit = 2000;
        let msgs = match history::lock_history(history) {
            Some(h) => h.recent_since(jid, since, limit).unwrap_or_default(),
            None => return,
        };
        self.insert_archive_rows(buf_idx, msgs);
    }

    /// Разложить страницу архива по буферу, пропуская уже показанное.
    ///
    /// Одна реализация на все загрузчики — окно по минутам, `/mam history`
    /// и пагинацию по курсору: копии цикла вставки расходились с форматом
    /// строк, а дедуп строится именно по этим строкам (`seen_message_keys`).
    ///
    /// Строки приходят `ORDER BY timestamp DESC`, поэтому идём без `.rev()`:
    /// `prepend_stamped` в том же порядке разворачивают их в хронологию
    /// (старые в начале, новые в конце). Оверфлов — один
    /// `trim_far_edge_to_max` после всего цикла, иначе обрезка съедала бы
    /// половину страницы на каждом шаге. Резать надо именно дальний от
    /// читателя край: загрузчик вызывается, когда окно прижато к верху, и
    /// обрезка головы замораживала `len`, а с ним и ход вверх (буфер на
    /// лимите становился тупиком — см. `Buffer::trim_far_edge_to_max`).
    /// Курсор пагинации сдвигается даже когда не вставилось ничего:
    /// страница прочитана, повторно читать её незачем.
    /// Возвращает число реально вставленных строк.
    fn insert_archive_rows(&mut self, buf_idx: usize, msgs: Vec<history::HistoryMessage>) -> usize {
        if msgs.is_empty() {
            return 0;
        }
        // Потолок читателя. Буферу разрешено разрастаться сверх `max_lines`,
        // пока окно смотрит назад (см. `Buffer::reader_cap`); на жёстком
        // потолке приём старых строк закрывается — резать дальше было бы либо
        // по читаемому, либо по свежему хвосту, к которому обязан вернуть `End`.
        // Курсор пагинации при этом НЕ двигается: страница остаётся
        // непрочитанной и будет взята, как только окно уйдёт вниз и потолок
        // станет обычным (либо строки освободятся).
        let cap = self.buffers.buffers[buf_idx].reader_cap();
        if self.buffers.buffers[buf_idx].messages.len() >= cap {
            tracing::debug!(
                "буфер {buf_idx}: история упёрлась в потолок {cap} строк, страница не подгружена"
            );
            return 0;
        }
        let page_oldest = msgs.last().map(|m| (m.timestamp, m.id));
        {
            let buf = &mut self.buffers.buffers[buf_idx];
            if let Some((ts, _)) = page_oldest {
                if buf.oldest_stamp.is_none_or(|old| ts < old) {
                    buf.oldest_stamp = Some(ts);
                }
            }
            buf.advance_archive_cursor(page_oldest);
        }
        // Ключи показанных строк — см. `seen_message_keys`: строка с меткой
        // дедуплицируется вместе со штампом, строка без метки — только по
        // паре (sender, body). Нормализация до bare JID нужна, чтобы
        // MAM-строка с ресурсом совпала с SQLite-строкой без ресурса.
        let (seen_live, seen_stamped) = Self::seen_message_keys(&self.buffers.buffers[buf_idx]);
        let mut inserted = 0usize;
        for msg in msgs.into_iter() {
            // Подписываем архивную строку тем же, чем подписана живая: ником
            // автора комнаты, а не адресом комнаты. Это не только косметика —
            // ключ дедупа строится из отображаемой строки
            // (`line_to_message_key`), и с адресом комнаты в позиции автора
            // живая реплика той же станции не считалась бы показанной.
            let sender = msg.sender_label();
            let direction_key = match msg.direction {
                history::Direction::Incoming => bare_key(sender),
                history::Direction::Outgoing => "me".to_string(),
            };
            let ts = msg.timestamp;
            if seen_live.contains(&(direction_key.clone(), msg.body.clone()))
                || seen_stamped.contains(&(direction_key, msg.body.clone(), ts))
            {
                continue;
            }
            let direction = match msg.direction {
                history::Direction::Incoming => format!("<{sender}>"),
                history::Direction::Outgoing => "<me>".into(),
            };
            let ts = self.format_stamp(ts);
            let line = format!("[{ts}] {direction} {}", msg.body);
            self.buffers.buffers[buf_idx].prepend_stamped(line, Some(msg.timestamp));
            inserted += 1;
        }
        if inserted > 0 {
            self.buffers.buffers[buf_idx].trim_far_edge_to_max();
        }
        self.buffers.buffers[buf_idx].clamp_scroll();
        inserted
    }

    /// Вставить строки архива в КОНЕЦ ленты — в отличие от
    /// [`insert_archive_rows`](Self::insert_archive_rows), который вставляет в
    /// начало и отводит курсор назад. Так догружают то, что осталось за нижним
    /// краем, когда лента упёрлась в потолок. Курсор не двигается: он описывает,
    /// сколько самой старой истории читатель уже видел, а догрузка снизу к этому
    /// отношения не имеет.
    ///
    /// Строки идут с датой из базы, поэтому порядок в ленте держится по
    /// штампам, а живые сообщения без метки остаются там, где встали. Дедуп по
    /// [`seen_message_keys`](Self::seen_message_keys) нужен, чтобы строка,
    /// которую успели показать живой, не появилась второй раз из архива.
    fn append_archive_rows(&mut self, buf_idx: usize, msgs: &[history::HistoryMessage]) -> usize {
        let (seen_live, seen_stamped) = Self::seen_message_keys(&self.buffers.buffers[buf_idx]);
        let mut appended = 0usize;
        for msg in msgs {
            let sender = msg.sender_label();
            let direction_key = match msg.direction {
                history::Direction::Incoming => bare_key(sender),
                history::Direction::Outgoing => "me".to_string(),
            };
            if seen_live.contains(&(direction_key.clone(), msg.body.clone()))
                || seen_stamped.contains(&(direction_key, msg.body.clone(), msg.timestamp))
            {
                continue;
            }
            let direction = match msg.direction {
                history::Direction::Incoming => format!("<{sender}>"),
                history::Direction::Outgoing => "<me>".into(),
            };
            let ts = self.format_stamp(msg.timestamp);
            let line = format!("[{ts}] {direction} {}", msg.body);
            // `push_stamped` сам держит потолок (`reader_cap`) и не трогает
            // окно, когда читатель смотрит назад.
            self.buffers.buffers[buf_idx].push_stamped(line, Some(msg.timestamp));
            appended += 1;
        }
        appended
    }

    /// Догрузить из базы то, что лента не приняла снизу. Возвращает число
    /// принятых строк; 0 — если база не новее ленты или истории нет вовсе.
    ///
    /// Отправная точка — самый свежий штамп ленты. Живые сообщения пишутся без
    /// метки, и если датированных строк нет вообще, остаётся только курсор
    /// пагинации: он указывает на самую свежую строку, которую лента успела
    /// показать из архива.
    fn pull_archive_tail(&mut self, jid: &str, buf_idx: usize) -> usize {
        let history = match self.history {
            Some(ref h) => h,
            None => return 0,
        };
        let after = match self.buffers.buffers[buf_idx]
            .newest_stamp()
            .or_else(|| self.buffers.buffers[buf_idx].archive_cursor.map(|c| c.0))
        {
            Some(ts) => ts,
            None => return 0,
        };
        // Берём сразу весь возможный хвост, а не страницу за страницей: `End`
        // обязан привести к самому свежему сообщению, а не к середине щели
        // между лентой и базой. Сколько влезет — решит потолок ленты.
        let limit = self.buffers.buffers[buf_idx].reader_cap();
        let (db_newest, rows) = match history::lock_history(history) {
            Some(h) => match (h.newest_stamp(jid), h.tail_after(jid, after, limit)) {
                (Ok(newest), Ok(rows)) => (newest, rows),
                (Err(e), _) | (_, Err(e)) => {
                    tracing::warn!("не догружен хвост {jid}: {e}");
                    return 0;
                }
            },
            None => return 0,
        };
        if db_newest.is_none_or(|ts| ts <= after) {
            return 0;
        }
        let appended = self.append_archive_rows(buf_idx, &rows);
        if appended > 0 {
            tracing::debug!("буфер {buf_idx}: догружено {appended} строк хвоста после {after}");
        }
        appended
    }

    /// `End`: опустить окно к самым свежим строкам. Если лента живёт в
    /// [`Buffer::reader_cap`](crate::buffer::Buffer::reader_cap) и часть
    /// архива за её нижним краем осталась за буфером, хвост сначала догружается
    /// — иначе `End` приводит в середину истории, а самое свежее сообщение
    /// нельзя увидеть вообще.
    /// `End`: опустить окно к самым свежим строкам. Если лента живёт в
    /// [`Buffer::reader_cap`](crate::buffer::Buffer::reader_cap) и часть
    /// архива за её нижним краем осталась за буфером, хвост догружается —
    /// иначе `End` приводит в середину истории, а самое свежее сообщение нельзя
    /// увидеть вообще.
    ///
    /// Порядок важен: окно опускается ДО догрузки. Пока читатель смотрит назад,
    /// потолок ленты вчетверо больше, и обрезка дальнего (нижнего) края съела бы
    /// ровно ту строку, которую только что принесли. Опустив окно, получаем
    /// обычный потолок и стрижку со стороны головы — то, что и нужно.
    pub fn go_to_the_newest(&mut self) {
        let idx = self.buffers.active;
        let jid = match self.buffers.buffers[idx].jid.clone() {
            Some(jid) => jid,
            None => {
                // Буфер без собеседника (служебная панель): ходить в базу не за чем.
                self.buffers.buffers[idx].scroll_to_bottom();
                return;
            }
        };
        self.buffers.buffers[idx].scroll_to_bottom();
        self.pull_archive_tail(&jid, idx);
        // На случай, когда догружать нечего, а лента всё ещё раздута назад:
        // потолок теперь обычный, и сжиматься надо сразу, не дожидаясь следующей
        // пришедшей строки.
        self.buffers.buffers[idx].trim_far_edge_to_max();
    }

    /// Загрузить следующую страницу архива — строки, лежащие строго до
    /// курсора буфера (`(timestamp, id)` последней прочитанной строки).
    /// Возвращает (размер страницы, самый свежий штамп страницы); страница
    /// меньше `limit` означает, что локальный архив кончился.
    ///
    /// Пагинация по курсору, а не по `OFFSET`: `OFFSET` считался по строкам
    /// базы, а caller передавал число строк буфера, где есть эхо отправителя,
    /// служебные уведомления и MAM-реплеи. Разница между этими двумя
    /// числами молча вырезалась из истории при каждой подгрузке.
    pub fn load_archive_page(
        &mut self,
        jid: &str,
        buf_idx: usize,
        limit: usize,
        cursor: Option<(i64, i64)>,
    ) -> (u64, Option<i64>) {
        let history = match self.history {
            Some(ref h) => h,
            None => return (0, None),
        };
        let msgs = match history::lock_history(history) {
            Some(h) => h.before_cursor(jid, cursor, limit).unwrap_or_default(),
            None => return (0, None),
        };
        let count = msgs.len() as u64;
        // Самое свежее из загруженного — первое в результате (новые-first).
        let newest_loaded = msgs.first().map(|m| m.timestamp);
        self.insert_archive_rows(buf_idx, msgs);
        (count, newest_loaded)
    }

    /// Загрузить N сообщений из SQLite-истории в начало буфера, пропуская offset последних.
    /// Возвращает количество загруженных строк (меньше limit = история кончилась).
    pub fn load_history_at_offset(
        &mut self,
        jid: &str,
        buf_idx: usize,
        limit: usize,
        offset: usize,
    ) -> (u64, Option<i64>) {
        let history = match self.history {
            Some(ref h) => h,
            None => return (0, None),
        };
        let msgs = match history::lock_history(history) {
            Some(h) => h.recent_with_offset(jid, limit, offset).unwrap_or_default(),
            None => return (0, None),
        };
        let count = msgs.len() as u64;
        // Самое свежее из загруженного — первый в результате (новые-first).
        let newest_loaded = msgs.first().map(|m| m.timestamp);
        // oldest_stamp, курсор пагинации, дедуп и оверфлов — общие для всех
        // загрузчиков (`insert_archive_rows`).
        self.insert_archive_rows(buf_idx, msgs);
        (count, newest_loaded)
    }

    /// Автоматически подгрузить ещё истории, если скролл достиг верха буфера.
    /// Вызывается на любой жест вверх по ленте — `PageUp`, колесо мыши и
    /// прыжок в начало (`scroll_chat_top`, клавиша `Home`). Использует
    /// `self.cmd_tx` для отправки MAM-запроса при исчерпании локальной
    /// истории.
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
        // Курсор, а не `msg_len`: `OFFSET` отмерялся по строкам базы, а в
        // буфере поверх них стоят эхо отправителя, служебные уведомления и
        // MAM-реплеи. Разницей между этими двумя числами архив и уезжал
        // вверх при каждой подгрузке, унося с собой и `oldest_stamp`.
        let cursor = self.buffers.buffers[buf_idx].archive_cursor;
        let (count, newest_loaded) = self.load_archive_page(jid, buf_idx, limit, cursor);

        // Gap detection: если между newest_loaded (самое свежее из загруженного)
        // и pre_load_oldest (самое старое из уже бывшего в буфере) есть пробел
        // больше gap_fill_days — заполняем его MAM-запросом.
        if count > 0 {
            if let (Some(newest), Some(oldest)) = (newest_loaded, pre_load_oldest) {
                let gap = oldest - newest;
                if gap > (self.mam_engine.config().gap_fill_days.max(1) as i64) * 86400 {
                    // Guard: не слать MAM, пока активна сессия для этого JID.
                    // `is_exhausted` сюда не пускай: флаг описывает последнюю
                    // страницовую проходку («сервер отдал всё, что просили»),
                    // а о дыре МЕЖДУ локальными строками не знает ничего.
                    // Локальный разрыв размером с порог — прямой сигнал, что
                    // сервер молчал не потому, что пуст, а потому, что его
                    // не спросили про этот интервал.
                    if self.mam_engine.has_session(jid) {
                        return;
                    }
                    tracing::debug!(
                        "AUTO_LOAD_MORE GAP: buf={buf_idx} gap={gap}s newest_loaded={newest} pre_load_oldest={oldest}",
                    );
                    if self.cmd_tx.is_some() {
                        if let Ok(to) = jid.parse::<Jid>() {
                            let groupchat = kind == BufferKind::Muc;
                            let mut result = self.mam_engine.handle_command(MamUserCmd::Expand {
                                jid: to,
                                newest,
                                oldest,
                                groupchat,
                            });
                            self.send_mam_commands(&mut result);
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
                msg_len,
                count,
                oldest_stamp,
            );
            if self.cmd_tx.is_some() {
                if let Ok(to) = jid.parse::<Jid>() {
                    let groupchat = kind == BufferKind::Muc;
                    // Локальная история кончилась — просим у сервера страницу
                    // сообщений строго старше самой старой датированной
                    // строки. Раньше здесь было окно в `gap_fill_days` шириной:
                    // за серверную дыру локальный `oldest_stamp` не уезжает
                    // (вставлять нечего), и то же самое пустое окно
                    // переопрашивалось на каждом жесте до бесконечности.
                    // `Older` — одна страница-выборка «до anchor»: граница
                    // уезжает вниз по фактическим серверным сообщениям и
                    // перепрыгивает пробел любого размера. Без
                    // `oldest_stamp` (лента только живая, без меток) якорь —
                    // «сейчас»: страница «до 1970 года» пуста на любом
                    // сервере. Движок за Older никогда не помечает архив
                    // пройденным, так что поход не отравливается вчерашним
                    // флагом исчерпанности.
                    let anchor = oldest_stamp
                        .unwrap_or_else(|| time::OffsetDateTime::now_utc().unix_timestamp());
                    // Одна страница «до якоря» — чужой многостраничный поход
                    // этому помеха: снимаем его с провода до отправки.
                    if let Some(cancel) = self.mam_break_walk(&to.to_string()) {
                        self.send_commands(vec![cancel]);
                    }
                    let mut result = self.mam_engine.handle_command(MamUserCmd::Older {
                        jid: to,
                        from: anchor,
                        groupchat,
                    });
                    self.send_mam_commands(&mut result);
                }
            }
        }
    }

    /// Скоуп `/search` на открытый разговор (П.35). Запрос из буфера чата или
    /// комнаты, в строке которого нет явного скоупа (`from:`, адрес-токен,
    /// `myself` — всё, что видит `jid_hint`), получает в префикс адрес буфера:
    /// парсер разворачивает токен в `from_jid`, а движок фильтрует по
    /// `jid_remote` — ключу разговора (для MUC там голый адрес комнаты, ники
    /// участников живут в отдельных колонках). Из статуса, хотлиста или буфера
    /// самого поиска строка возвращается как есть — там человек смотрит на всё
    /// сразу. Скаупированная строка едет и на провод, и в ключ буфера:
    /// `SearchResult` роутится по точному запросу, префикс обязан быть в обеих.
    pub(crate) fn scoped_search_query(&self, args: &str) -> String {
        let buf = self.buffers.active();
        if !matches!(
            buf.kind,
            crate::buffer::BufferKind::Chat | crate::buffer::BufferKind::Muc
        ) {
            return args.to_string();
        }
        let Some(jid) = buf.jid.as_deref() else {
            return args.to_string();
        };
        let explicit = args
            .split_whitespace()
            .any(|tok| tok.starts_with("from:") || crate::history::jid_hint(tok).is_some());
        if explicit {
            args.to_string()
        } else {
            format!("{jid} {args}")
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
                let nick = bm
                    .nick
                    .as_deref()
                    .map(|n| format!(" nick={n}"))
                    .unwrap_or_default();
                let pw = bm
                    .password
                    .as_ref()
                    .map(|_| " [password set]")
                    .unwrap_or_default();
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
            None => {
                // Первая стрелка вверх из свежего ввода: прячем черновик,
                // чтобы стрелка вниз вернула именно его, а не пустое поле.
                self.history_draft = self.input.lines().join("\n");
                self.input_history.len() - 1
            }
            _ => return,
        };
        self.history_pos = Some(pos);
        let text = self.input_history[pos].clone();
        self.replace_input(&text);
    }

    /// Перейти к следующему сообщению в истории.
    pub fn history_next(&mut self) {
        match self.history_pos {
            Some(p) if p + 1 < self.input_history.len() => {
                let pos = p + 1;
                self.history_pos = Some(pos);
                let text = self.input_history[pos].clone();
                self.replace_input(&text);
            }
            Some(_) => {
                // За концом истории — не пустой ввод, а тот самый черновик,
                // который мы спрятали на первой стрелке вверх.
                self.history_pos = None;
                let draft = std::mem::take(&mut self.history_draft);
                self.replace_input(&draft);
            }
            None => {}
        }
    }

    /// Нажатие, изменившее текст поля, означает, что человек взял подставленное
    /// стрелкой вверх сообщение как обычный текст: прогулка по истории на этом
    /// кончена. Без этого `history_pos` оставался в середине истории, следующая
    /// стрелка вверх листала её дальше вместо новой прогулки, а стрелка вниз за
    /// конец истории вставляла припаркованный черновик — то есть стирала ровно
    /// те символы, что человек только что напечатал.
    ///
    /// Критерий — рассогласование текста с тем, что реально подставлено, а не
    /// сам факт нажатия: перемещение курсора стрелками влево/вправо тоже
    /// доходит до `on_typed`, прогулку при нём закрывать нельзя.
    fn end_history_walk_if_edited(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        let shown = self
            .input_history
            .get(pos)
            .map(String::as_str)
            .unwrap_or_default();
        if self.input.lines().join("\n") != shown {
            self.history_pos = None;
            self.history_draft.clear();
        }
    }

    /// Отменить прогулку по истории: вернуть припаркованный черновик и забыть
    /// позицию. `true` означает «отменять было что» — ветка `Esc` в цикле
    /// событий трактует это как «клавиша израсходована» и фокус не переключает,
    /// ровно как с попапом дополнения, контекстным меню и режимом копирования:
    /// один Esc — одно действие.
    ///
    /// Черновик забирается целиком (`take`), а не оставляется на потом:
    /// прогулка уже закончена, а следующая стрелка вверх обязана припарковать
    /// текущий текст, а не этот.
    pub fn cancel_history_walk(&mut self) -> bool {
        if self.history_pos.take().is_none() {
            return false;
        }
        let draft = std::mem::take(&mut self.history_draft);
        self.replace_input(&draft);
        true
    }

    /// Заменить содержимое поля ввода целиком — строкой из истории или
    /// припаркованным черновиком. Многострочный ввод (Shift+Enter) задаётся
    /// строками, а не вставкой с `\n` внутри одной: так курсор остаётся там,
    /// где должен, а цикл Tab-дополнения сбрасывается — он относился к прежней
    /// строке.
    fn replace_input(&mut self, text: &str) {
        self.tab_state = None;
        if text.is_empty() {
            self.input.clear();
            return;
        }
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let last_row = lines.len() - 1;
        let last_col = lines[last_row].chars().count();
        self.input.set_lines(lines, (last_row, last_col));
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

    /// Текст `<status/>` собеседника — самый свежий непустой среди живых
    /// ресурсов. Спрашивается именно у живых, а не из отдельной копилки на
    /// контакт: текст телефона, умершего час назад, висел бы в заголовке, когда
    /// человек давно вернулся к клавиатуре с другого девайса.
    pub fn peer_status_of(&self, bare: &str) -> Option<&str> {
        self.contact_resources
            .get(bare)?
            .iter()
            .rev()
            .find_map(|r| r.status.as_deref().filter(|s| !s.is_empty()))
    }

    /// Адресат файловой передачи (S5B/IBB): голый JID уточняется до живого
    /// ресурса, полный возвращается как есть.
    ///
    /// XEP-0065 §2.3 и XEP-0047 мыслят оффер конкретному ресурсу — и дело не
    /// в вежливости: ejabberd bare-IQ на сессии не роутит вовсе,
    /// `gen_iq_handler` на незнакомый namespace отвечает
    /// `service-unavailable`, и до пира bytestream-оффер или `<open/>` не
    /// доходит. Prosody вещает bare на все ресурсы — именно эта разница и
    /// вскрылась на прогоне П.33 против второго сервера. Есть живой ресурс
    /// в кэше — берём самый свежий (хвост списка); нет — оставляем голый:
    /// на серверах, которые умеют, он по-прежнему проходит.
    pub fn transfer_target(&self, jid: &Jid) -> Jid {
        if jid.resource().is_some() {
            return jid.clone();
        }
        let key = roster_key(&jid.to_bare().to_string());
        match self.contact_resources.get(&key).and_then(|v| v.last()) {
            Some(res) => format!("{jid}/{}", res.name)
                .parse::<Jid>()
                .unwrap_or_else(|_| jid.clone()),
            None => jid.clone(),
        }
    }

    /// Сводка об открытом разговоре — по буферу `idx`. Одни и те же данные
    /// читают заголовок рамки чата и `/whois`.
    pub fn chat_context(&self, idx: usize) -> ChatContext {
        let Some(buf) = self.buffers.buffers.get(idx) else {
            return ChatContext::default();
        };
        match buf.jid.as_deref() {
            Some(jid) => self.context_of(jid, buf.kind),
            None => ChatContext::default(),
        }
    }

    /// То же по адресу, а не по вкладке: `/whois <jid>` спрашивает про контакт,
    /// который может нигде не открыт, — данные о нём всё равно лежат в ростере
    /// и таблицах presence, и молчать из-за отсутствия вкладки значит врать,
    /// что ничего не известно.
    pub fn context_of(&self, jid: &str, kind: crate::buffer::BufferKind) -> ChatContext {
        if kind == crate::buffer::BufferKind::Muc {
            let live = self.room_occupants.get(jid);
            let my_nick = self.room_nicks.get(jid).cloned();
            // Роль своя — та, что сервер прислал про станцию с кодом 110, то
            // есть про ник, под которым стоим мы, а не про первого попавшегося.
            let my_role = live
                .zip(my_nick.as_deref())
                .and_then(|(people, me)| {
                    people.iter().find(|o| o.nick == me).and_then(|o| o.role.clone())
                });
            return ChatContext {
                occupants: live.map(|v| v.len()),
                topic: self.room_topics.get(jid).cloned().filter(|t| !t.is_empty()),
                my_nick,
                my_role,
                ..Default::default()
            };
        }
        let bare = roster_key(&crate::xmpp::util::bare_key(jid));
        ChatContext {
            presence: self.roster.get(&bare).map(|e| e.presence),
            status: self.peer_status_of(&bare).map(str::to_owned),
            mood: self.contact_moods.get(&bare).map(|m| m.display()),
            devices: self.contact_resources.get(&bare).map_or(0, |v| v.len()),
            ..Default::default()
        }
    }

    /// Вид адреса для [`App::context_of`]: комнатой считается и то, что открыто
    /// в кладке как комната, и то, о чём есть MUC-данные при отсутствии вкладки
    /// (человек мог выйти, а досье на комнату оставаться).
    pub fn jid_kind(&self, jid: &str) -> crate::buffer::BufferKind {
        if let Some(idx) = self.buffers.find_by_jid(jid) {
            return self.buffers.buffers[idx].kind;
        }
        if self.room_occupants.contains_key(jid)
            || self.room_nicks.contains_key(jid)
            || self.room_topics.contains_key(jid)
        {
            crate::buffer::BufferKind::Muc
        } else {
            crate::buffer::BufferKind::Chat
        }
    }

    /// Добавить сообщение в историю (без дубликатов, макс. 50).
    pub fn push_history(&mut self, text: &str) {
        let text = text.to_string();
        // Отправка закрывает прогулку по истории: вызывающий всё равно чистит
        // поле ввода, а припаркованный черновик ею же и израсходован. Сбрасывать
        // надо до проверки на дубликат — отправленное «то же самое» выходило по
        // раннему return, history_pos оставался в середине истории, и следующая
        // стрелка вверх листала историю дальше, вместо того чтобы начать новую
        // прогулку и припарковать только что набранное.
        self.history_pos = None;
        self.history_draft.clear();
        // Не дублировать последнюю запись
        if self.input_history.last() == Some(&text) {
            return;
        }
        self.input_history.push(text);
        if self.input_history.len() > 50 {
            self.input_history.remove(0);
        }
    }

    /// Обновить списки кандидатов для автодополнения.
    fn update_jid_candidates(&mut self) {
        let mut candidates: Vec<String> = Vec::new();
        let mut muc_cands: Vec<String> = Vec::new();

        // Из ростера — только в jid_candidates (контакты)
        for entry in self.roster.values() {
            if !candidates.contains(&entry.jid) {
                candidates.push(entry.jid.clone());
            }
        }
        // Из буферов: MUC — в muc_candidates, остальные — в jid_candidates
        for buf in self.buffers.buffers.iter() {
            if buf.kind == crate::buffer::BufferKind::Search {
                continue;
            }
            if buf.kind == crate::buffer::BufferKind::Status {
                continue;
            }
            if buf.kind == crate::buffer::BufferKind::Debug {
                continue;
            }
            if buf.kind == crate::buffer::BufferKind::Bookmarks {
                continue;
            }
            if let Some(jid) = &buf.jid {
                if buf.kind == crate::buffer::BufferKind::Muc {
                    if !muc_cands.contains(jid) {
                        muc_cands.push(jid.clone());
                    }
                } else if !candidates.contains(jid) {
                    candidates.push(jid.clone());
                }
            }
        }
        // Из PEP-букмарков (XEP-0402) — в muc_candidates
        for bm in &self.bookmarks {
            let jid = bm.room.to_string();
            if !muc_cands.contains(&jid) {
                muc_cands.push(jid);
            }
        }
        // Сортируем для единообразия
        muc_cands.sort();
        candidates.sort();

        self.jid_candidates = candidates;
        self.muc_candidates = muc_cands;
    }

    /// Обработать Tab — дополнить ввод, а при неопределённости открыть
    /// fzf-попап завершения.
    ///
    /// Кандидат ровно один — подставляем его сразу, без попапа: окно ради
    /// единственной строки лишь отнимает лишнее нажатие.
    /// Кандидатов несколько — открываем попап; если он уже открыт — закрываем,
    /// применив выделенное. Стрелки, фильтрация и Esc обрабатываются в
    /// `run_loop`.
    pub fn handle_tab(&mut self, _shift: bool) {
        let line = self.input.lines().join("\n");
        if line.is_empty() && self.completion_popup.is_none() {
            return;
        }

        // Если попап уже открыт — применяем текущий выбор и закрываем
        if self.completion_popup.is_some() {
            self.apply_completion_selection();
            return;
        }

        let (row, col) = self.input.cursor();
        let col = self
            .input
            .lines()
            .iter()
            .take(row)
            .map(|l| l.chars().count() + 1)
            .sum::<usize>()
            + col;

        let bounds = completion::word_bounds(&line, col);
        let word = &line[bounds.0..bounds.1];
        let prefix = line[..bounds.0].to_string();

        // Tab после `/help ` — browse-окно справки, а не дополнение адреса.
        // Режим решается ровно один раз здесь и уезжает внутрь окна: иначе
        // рисовальщик и Enter разбирали бы строку порознь и разъезжались с
        // ней, как ростер до того, как навигация и рисунок стали одной
        // функцией.
        if let Some(source) = help::browse_source(&line) {
            self.completion_popup = Some(CompletionPopup {
                candidates: help::browse_candidates(&source),
                selected: 0,
                // Уже набранное слово — он же фильтр. Косая черта после
                // `/help ` — украшение: `/help /the` ищет ту же тему, что
                // `/help the`.
                filter: word.trim_start_matches('/').to_string(),
                scroll_offset: 0,
                prefix: prefix.clone(),
                suffix: line[bounds.1..].to_string(),
                bounds,
                mode: PopupMode::Help(source),
                filter_from: 0,
            });
            return;
        }

        // Какое окно показывать и из чего. Файлы решаются раньше ростера:
        // `/upload /tm<Tab>` обязан вести в `/tmp`, а не искать команду `tmp` и
        // тем более не предлагать адреса.
        let (candidates, mode, filter, filter_from) =
            match filepick::word_under_cursor(&line, col) {
                Some(word) => {
                    let target = filepick::split(&word);
                    // Набранное после слэша — он же фильтр: `/upload /etc/ho`
                    // ищет в `/etc/` по «ho». Ищется по имени файла, а не по
                    // пути: `/tmp/repo/ho` — это про `ho`, а не про `repo`.
                    let filter_from = target.name_at();
                    (
                        filepick::listing(&target),
                        PopupMode::Files,
                        target.tail,
                        filter_from,
                    )
                }
                None => {
                    self.update_jid_candidates();
                    let candidates = completion::find_candidates(
                        word,
                        &self.jid_candidates,
                        &self.muc_candidates,
                        Some(&prefix),
                    );
                    match candidates {
                        Some(candidates) => (candidates, PopupMode::Completion, String::new(), 0),
                        None => return,
                    }
                }
            };

        if candidates.is_empty() {
            return;
        }
        if candidates.len() == 1 {
            // Выбирать не из чего — окно избыточно, сразу подставляем.
            if candidates[0] == word {
                // Слово уже дополнено до конца: подстановка ничего не
                // меняет, а `clear()` + `insert_str()` перекинули бы каретку
                // через хвост строки при Tab в середине слова.
                return;
            }
            let suffix = line[bounds.1..].to_string();
            self.apply_candidate(&prefix, &suffix, &candidates[0], mode == PopupMode::Files);
            return;
        }
        self.completion_popup = Some(CompletionPopup {
            candidates,
            selected: 0,
            filter,
            scroll_offset: 0,
            prefix: prefix.clone(),
            suffix: line[bounds.1..].to_string(),
            bounds,
            mode,
            filter_from,
        });
    }

    /// Применить выбранный в попапе кандидат и закрыть попап.
    fn apply_completion_selection(&mut self) {
        let popup = match self.completion_popup.take() {
            Some(p) => p,
            None => return,
        };
        let filtered = popup.filtered();
        if filtered.is_empty() {
            return;
        }
        let sel = popup.selected.min(filtered.len().saturating_sub(1));
        let candidate = filtered[sel].clone();
        if let PopupMode::Help(source) = popup.mode {
            self.apply_help_candidate(source, &candidate, &popup);
            return;
        }
        // Каталог — не ответ, а шаг внутрь.
        let drills = popup.mode == PopupMode::Files && candidate.ends_with('/');
        self.apply_candidate(
            &popup.prefix,
            &popup.suffix,
            &candidate,
            popup.mode == PopupMode::Files,
        );
        // Выбранный каталог тут же раскрывается: иначе спуск в `~/Загрузки/2026`
        // стоил бы «Enter, Tab» на каждый уровень, а не один Enter.
        if drills {
            self.handle_tab(false);
        }
    }

    /// Подстановка из browse-окна справки.
    ///
    /// Темы вставляются в уже набранное `/help …` одним ключом — строка списка
    /// это ещё и аннотация, и в поле ввода ей не место. Значения аргументов
    /// собирают команду заново: `/help ` внутри `/help /theme dark` человеку
    /// не нужен, он смотрел справку, чтобы набрать саму команду.
    fn apply_help_candidate(&mut self, source: BrowseSource, candidate: &str, popup: &CompletionPopup) {
        match source {
            BrowseSource::Topics => {
                let key = help::topic_of_candidate(candidate);
                self.apply_candidate(&popup.prefix, &popup.suffix, key, popup.mode == PopupMode::Files);
            }
            BrowseSource::Args(command, _) => {
                self.apply_candidate(
                    &format!("/{command} "),
                    "",
                    help::topic_of_candidate(candidate),
                    false,
                );
            }
        }
    }

    /// Подставить кандидата вместо дополняемого слова и оставить каретку на
    /// его конце. Общий путь для выбора из попапа и для единственного
    /// кандидата, ради которого попап не открывается.
    fn apply_candidate(&mut self, prefix: &str, suffix: &str, candidate: &str, quote: bool) {
        // Путь с пробелом в кавычках — иначе его не прочесть ни токенизатору команд,
        // ни следующему Tab: без котирования он перестанет быть одним словом. Флаг
        // решает вызывающий (только файловый режим); JID-строки остаются как есть.
        let candidate = if quote {
            crate::cmdline::quote_arg(candidate)
        } else {
            candidate.to_string()
        };
        let final_line = format!("{prefix}{candidate}{suffix}");
        let head = format!("{prefix}{candidate}");
        self.input.clear();
        self.input.insert_str(&final_line);
        self.place_cursor_after(&head);
        self.tab_state = None;
    }

    /// Закрыть попап без применения (Esc).
    pub fn cancel_completion(&mut self) {
        self.completion_popup = None;
    }

    /// Отфильтрованный список кандидатов.
    pub fn filtered_candidates(&self) -> Vec<String> {
        match &self.completion_popup {
            Some(popup) => popup.filtered(),
            None => Vec::new(),
        }
    }

    /// Шаг каретки в окне дополнения.
    ///
    /// Держится в [`App`], а не в цикле событий, по той же причине, по какой
    /// туда же уехала навигация ростера: внутри `run_loop` ни один из этих
    /// шагов не проверить, и именно поэтому окно годами не следовало за
    /// кареткой.
    /// После движения окно подтягивается ([`CompletionPopup::follow_window`]) —
    /// минимальным сдвигом, достаточным, чтобы каретка осталась видна.
    pub fn completion_move(&mut self, movement: CompletionMove) {
        let visible = self.popup_visible_rows.get().max(1);
        let popup = match self.completion_popup.as_mut() {
            Some(p) => p,
            None => return,
        };
        let n = popup.filtered().len();
        if n == 0 {
            return;
        }
        popup.selected = match movement {
            CompletionMove::Up => {
                if popup.selected == 0 {
                    n - 1
                } else {
                    popup.selected - 1
                }
            }
            CompletionMove::Down => {
                if popup.selected + 1 >= n {
                    0
                } else {
                    popup.selected + 1
                }
            }
            CompletionMove::PageUp => popup.selected.saturating_sub(visible),
            CompletionMove::PageDown => (popup.selected + visible).min(n - 1),
            CompletionMove::Home => 0,
            CompletionMove::End => n - 1,
        };
        popup.follow_window(visible);
    }

    /// Оборот колеса над окном дополнения: каретка идёт на `lines` строк и у
    /// краёв останавливается. Циклить здесь хуже стрелок: три строки за раз
    /// легко перелетают через весь список, а «неожиданный» первый кандидат под
    /// подсветкой — это ещё и случайно выбранный кандидат.
    pub fn completion_wheel(&mut self, lines: isize) {
        let visible = self.popup_visible_rows.get().max(1);
        let popup = match self.completion_popup.as_mut() {
            Some(p) => p,
            None => return,
        };
        let n = popup.filtered().len();
        if n == 0 {
            return;
        }
        let next = (popup.selected as i64 + lines as i64).clamp(0, n as i64 - 1);
        popup.selected = next as usize;
        popup.follow_window(visible);
    }

    /// Навигация вверх по списку попапа (стрелка). Имя осталось: его зовёт
    /// цикл событий и тесты, а вся логика — в [`App::completion_move`].
    pub fn completion_prev(&mut self) {
        self.completion_move(CompletionMove::Up);
    }

    /// Навигация вниз по списку попапа (стрелка).
    pub fn completion_next(&mut self) {
        self.completion_move(CompletionMove::Down);
    }

    /// Символ фильтра: список пересобирается и может сузиться, поэтому окно
    /// пересчитывается целиком ([`CompletionPopup::follow_window`]) — он же
    /// ставит каретку на первого кандидата, с которого начинают смотреть.
    pub fn completion_filter_push(&mut self, c: char) {
        let visible = self.popup_visible_rows.get().max(1);
        if let Some(popup) = self.completion_popup.as_mut() {
            popup.filter.push(c);
            popup.selected = 0;
            popup.follow_window(visible);
        }
    }

    /// Удалить последний символ из фильтра попапа.
    pub fn completion_filter_pop(&mut self) {
        let visible = self.popup_visible_rows.get().max(1);
        if let Some(popup) = self.completion_popup.as_mut() {
            popup.filter.pop();
            popup.selected = 0;
            popup.follow_window(visible);
        }
    }

    /// Очистить фильтр попапа.
    pub fn completion_filter_clear(&mut self) {
        let visible = self.popup_visible_rows.get().max(1);
        if let Some(popup) = self.completion_popup.as_mut() {
            popup.filter.clear();
            popup.selected = 0;
            popup.follow_window(visible);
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
}

/// Текущее время как HH:MM (локальное). Используется для статусных строк,
/// где полная дата не нужна.
pub fn now() -> String {
    use time::OffsetDateTime;
    let local = OffsetDateTime::now_utc().to_offset(crate::xmpp::util::display_offset());
    format!("{:02}:{:02}", local.hour(), local.minute())
}

/// Форматировать Unix timestamp (i64) как HH:MM — в том же поясе, что и вся
/// лента ([`crate::xmpp::util::display_offset`], локальное с fallback на UTC).
/// Для чатов используйте [`format_ts_config`] или метод `App::format_stamp`.
pub fn format_ts_unix(ts: i64) -> String {
    if let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ts) {
        let local = dt.to_offset(crate::xmpp::util::display_offset());
        format!("{:02}:{:02}", local.hour(), local.minute())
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

    // Тот же пояс, что у всей ленты (системный, UTC как запасной вариант).
    let local = dt.to_offset(crate::xmpp::util::display_offset());

    // Базовый «всегда время»
    let time_str = if fmt == "iso" {
        // ISO 8601 / RFC 3339 — с локальным смещением, а не UTC
        let local = dt.to_offset(crate::xmpp::util::display_offset());
        return local
            .format(&time::format_description::well_known::Rfc3339)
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
                local.year(),
                local.month() as u8,
                local.day(),
                time_str,
            )
        }
        "date" => {
            format!(
                "{:04}-{:02}-{:02}",
                local.year(),
                local.month() as u8,
                local.day()
            )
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
                    format!(
                        "{:04}-{:02}-{:02} {}",
                        local.year(),
                        local.month() as u8,
                        local.day(),
                        time_str
                    )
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
    mam_max_stanzas: u32,
    mam_min_messages: u32,
    upload_cap: u64,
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
    // Пока экран принадлежит нам, трейс паники не имеет права печататься
    // поверх кадра: байты мимо diff буфер ratatui не видит и хвост строки
    // остаётся съеденным до полной перерисовки.
    crate::terminal::install_panic_hook(&caps);

    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(jid, spell_checker, ui, theme, ox_enabled, history);
    // `[account.mam]` в движок: `App::new` про него не знает, а без этого шага
    // `max_stanzas` читался бы только комнатным запросом на коннекте и
    // игнорировался всей пагинацией (`MamEngine::apply_user_config`).
    app.mam_engine.apply_user_config(mam_max_stanzas, mam_min_messages);
    // `[account.upload] max_size` — тем же манером: `App::new` про аккаунтный
    // конфиг не знает, а конструктор вызывают 40+ тестов, которым кап по
    // умолчанию ровно нужен, а не ещё один аргумент.
    app.upload_cap = upload_cap;
    // Загружаем сохранённое состояние (show/status/mood) из history
    app.load_state();
    // Диагностика «съедаемых» символов: сверка кадра с реальной сеткой
    // терминала. По умолчанию выключена (`XMPP_TUI_SCREEN_CHECK` не задана) и
    // тогда стоит ровно одну проверку флага на кадр.
    let checker = crate::screen_check::ScreenChecker::from_env();
    run_loop(&caps, &mut terminal, &mut app, xmpp_event_rx, xmpp_cmd_tx, checker).await?;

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
        Self {
            caps: None,
            restored: false,
        }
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
        // Экран больше не наш: с этой минуты панике снова разрешён stderr.
        // Прятать её в журнал вне TUI — значит лишать пользователя ошибки
        // целиком, а хук мы уже не снимаем (снимать нечем: `take_hook` вернул
        // бы не дефолтный вариант).
        crate::terminal::set_tui_thread(None);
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

/// Применить сдвинутый слой к клавише, пришедшей из kitty-протокола.
///
/// В CSI-u кодпоинт — базовый, НЕ сдвинутый: «shift-ность» живёт исключительно
/// в байте модификаторов, а сдвинутый знак терминал добавляет третьим числом и
/// только когда запрошен `REPORT_ALTERNATE_KEYS`. Первый защитный слой — тот
/// флаг ([`crate::terminal::TerminalCapabilities::enable_all`]); здесь второй,
/// для терминалов, которые флаг проигнорировали. Без обоих `Shift+a` долетал до
/// поля ввода как `a`.
///
/// Трогаем только буквы: `char::to_uppercase` знает раскладку не хуже нас
/// (кириллица включительно) и идемпотентен, так что уже сдвинутый знак из
/// первого слоя не портится. Цифры и пунктуацию не трогаем — их сдвинутый слой
/// зависит от раскладки (`4`+shift — `;` в русской, `$` в американской),
/// угадывать нечего. Набор модификаторов сохраняем как есть: на `SHIFT`
/// держится выделение текстового поля, а комбинации вида `Ctrl+Shift+q` матчатся
/// в `run_loop` по точному набору.
pub fn apply_shift_layer(key: KeyEvent) -> KeyEvent {
    if key.modifiers == KeyModifiers::SHIFT {
        if let KeyCode::Char(c) = key.code {
            if c.is_alphabetic() {
                if let Some(shifted) = c.to_uppercase().next() {
                    return KeyEvent {
                        code: KeyCode::Char(shifted),
                        ..key
                    };
                }
            }
        }
    }
    key
}

/// Сколько кадров подряд готовы перерисовать из-за несовпавшего размера.
pub const RESIZE_REDRAW_BUDGET: u32 = 5;

/// Ожидание размера терминала после `Event::Resize`.
///
/// Ветка `Event::Resize` не может просто «ничего не делать»: перерисовку делает
/// `Terminal::autoresize`, который меряет терминал сам (`TIOCGWINSZ`) в момент
/// кадра, а событие приходит раньше, чем мультиплексор успевает поменять ответ
/// ioctl (проверялось на tmux). Значит кадр, нарисованный сразу за событием,
/// выходит СТАРОЙ геометрией, а дальше всё зависит от удачи: без нового события
/// экран живёт с ней до `idle_ms`, который без фокуса доходит до 5 с.
///
/// Хранитель и сравнивает два источника — объявленный событием размер и площадь
/// реально нарисованного кадра. Бюджет нужен, чтобы не гонять цикл по 20 кадров
/// в секунду на терминале, который размер не согласует никогда: ради нуля
/// процентов CPU в простое и существовал флаг `dirty`.
#[derive(Debug, Default)]
pub struct ResizeWatch {
    wanted: Option<(u16, u16)>,
    retries: u32,
}

impl ResizeWatch {
    /// Терминал объявил новый размер.
    pub fn note(&mut self, width: u16, height: u16) {
        self.wanted = Some((width, height));
        self.retries = RESIZE_REDRAW_BUDGET;
    }

    /// Нужно ли перерисовать кадр размером `drawn`. `true` только пока кадр не
    /// доехал до объявленного размера и бюджет не исчерпан.
    pub fn stale(&mut self, drawn: (u16, u16)) -> bool {
        let Some(wanted) = self.wanted else {
            return false;
        };
        if drawn == wanted {
            self.wanted = None;
            return false;
        }
        if self.retries == 0 {
            return false;
        }
        self.retries -= 1;
        true
    }
}

async fn run_loop(
    caps: &TerminalCapabilities,
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    mut screen_checker: crate::screen_check::ScreenChecker,
) -> color_eyre::Result<()> {
    let mut should_quit = false;
    let mut signals = Signals::new();
    // Ждём, пока нарисованный кадр совпадёт с размером, который терминал
    // объявил последним `Event::Resize`.
    let mut resize_watch = ResizeWatch::default();
    // Флаг «есть что перерисовать»: взводится при любом XMPP-событии или
    // действии пользователя; снимается после рендера. Позволяет не дёргать
    // `terminal.draw()` впустую, что и было главной причиной 20% CPU.
    let mut dirty = true;
    // Момент последнего рендера. Когда `dirty == false`, кадр всё ещё
    // может понадобиться: отметка «печатает» гаснет сама, через
    // `TYPING_TIMEOUT` (`App::visual_tick_due`). Больше в кадре часов нет
    // — мигание курсора на терминале, и без нас мигает.
    let mut last_render = Instant::now();

    // Сохраняем cmd_tx в App для автоподгрузки истории и других нужд
    app.cmd_tx = Some(xmpp_cmd_tx.clone());

    loop {
        // 1. Неблокирующий приём XMPP-событий — до `MAX_EVENTS_PER_TICK` за
        //    проход. Между проходами цикл не спит, пока канал неполит
        //    (`App::tick_sleep_ms`), так что лавина влезает в несколько проходов.
        for _ in 0..MAX_EVENTS_PER_TICK {
            match xmpp_event_rx.try_recv() {
                Ok(event) => {
                    dirty = true;
                    if xmpp_task_gone(Some(&event)) {
                        tracing::info!(
                            "канал XMPP-событий закрыт — задача завершилась, выхожу из цикла"
                        );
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
            // Сохраняем состояние перед выходом
            app.save_state();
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

        // 1c. Отправка «paused» после того, как печать прекратилась, больше
        //     не ждёт кадра: force_render стал событийным, а сама отправка
        //     рисования не требует.
        app.check_composing_timer(&xmpp_cmd_tx);

        // 2. Рендер — только если есть изменения (dirty) или созрел видимый
        //    таймер (погасшая отметка «печатает», `visual_tick_due`).
        let force_render = app.visual_tick_due(last_render, Instant::now());
        if dirty || force_render {
            // Страховка списка непрочитанного: `set_scroll` и `clear_lines`
            // меняют `unread` мимо менеджера, и без этого шага вкладка жила бы
            // состоянием прошлого события. Пересборка внутри защищена от
            // холостого вызова, так что на кадр — только сверка строк.
            app.buffers.refresh_hotlist();
            app.update_spell_highlights();
            // `want` — что обязан показать терминал, снятое с ТОГО буфера,
            // который только что ушёл в diff (то есть изнутри кадра). Снимается
            // всегда: дёргать терминал вне кадра нельзя, а выключенному чекеру
            // этот снимок не нужен — он проверит флаг и вернёт управление.
            let mut want = Vec::new();
            let mut frame_area = (0u16, 0u16);
            render_with_sync(caps, terminal, |f| {
                ui(f, app);
                frame_area = (f.area().width, f.area().height);
                if screen_checker.enabled() {
                    want = crate::screen_check::want_rows(f.buffer_mut());
                }
            })?;
            if screen_checker.after_frame(&want, frame_area, "кадр") {
                // Экран противоречит буферу, значит `previous` врал: дифф,
                // который считает ячейку совпавшей, больше о ней не скажет —
                // так дыра и жила до полной перерисовки (то есть до меню
                // поверх). Сброс кэша стоит один лишний кадр и делает
                // расхождение невидимым вместо «сама зарастёт когда-нибудь».
                terminal.clear()?;
            }
            last_render = Instant::now();
            dirty = false;
            if resize_watch.stale(frame_area) {
                dirty = true;
            }
        }

        // 3. Ввод — блокирующий `poll` вместо старого 5-мс busy-poll. Пока в
        //    канале XMPP пусто, поток спит весь такт — 0% CPU. Если событие
        //    уже лежит, сон нулевой: следующая порция принимается немедленно,
        //    и лавина архива не растягивается на полминуты
        //    ([`App::tick_sleep_ms`]). Нажатая клавиша будит poll мгновенно в
        //    любом случае, так что на отзывчивость это не влияет.
        let idle_ms = app.tick_sleep_ms(!xmpp_event_rx.is_empty());
        if crossterm::event::poll(tokio::time::Duration::from_millis(idle_ms))? {
            let mut crossterm_event = crossterm::event::read()?;
            if let Event::Key(key) = &crossterm_event {
                if key.kind == KeyEventKind::Press {
                    crossterm_event = Event::Key(apply_shift_layer(*key));
                }
            }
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
                                    app.buffers.push_message(
                                        0,
                                        "✓ TOFU: certificate accepted".to_string(),
                                    );
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                KeyCode::Char('n') | KeyCode::Char('N') => {
                                    let _ = xmpp_cmd_tx.send(XmppCommand::TofuResponse {
                                        host: host.clone(),
                                        accept: false,
                                    });
                                    app.buffers.push_message(
                                        0,
                                        "✗ TOFU: certificate rejected".to_string(),
                                    );
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                KeyCode::Esc => {
                                    let _ = xmpp_cmd_tx.send(XmppCommand::TofuResponse {
                                        host: host.clone(),
                                        accept: false,
                                    });
                                    app.buffers.push_message(
                                        0,
                                        "TOFU: confirmation skipped (Esc)".to_string(),
                                    );
                                    app.tofu_challenge = None;
                                    continue;
                                }
                                _ => continue, // игнорируем другие клавиши
                            }
                        }

                        // Ростер переключается из любого фокуса — проверять
                        // раньше поиска и контекстного меню, иначе там клавиши
                        // глушатся своими ветками.
                        if app.handle_roster_hotkey(key.code) {
                            continue;
                        }

                        // Если открыто контекстное меню — обрабатываем навигацию в нём
                        if app.context_menu.visible {
                            match key.code {
                                KeyCode::Up => {
                                    app.context_menu.selected =
                                        app.context_menu.selected.saturating_sub(1);
                                }
                                KeyCode::Down => {
                                    let max = app.context_menu.items.len().saturating_sub(1);
                                    app.context_menu.selected =
                                        usize::min(app.context_menu.selected + 1, max);
                                }
                                KeyCode::Enter => {
                                    let action =
                                        app.context_menu.items[app.context_menu.selected].action;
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
                                KeyCode::PageUp
                                | KeyCode::PageDown
                                | KeyCode::Home
                                | KeyCode::End
                                | KeyCode::Menu
                                | KeyCode::F(10) => false,
                                // Все остальные клавиши в режиме поиска глушим
                                _ => true,
                            };
                            if consumed {
                                continue;
                            }
                            // fall through — скролл, меню и т.п.
                        }

                        // Режим копирования (выбор нескольких сообщений).
                        if app.copy_mode {
                            match key.code {
                                KeyCode::Esc | KeyCode::Char('q') => {
                                    app.exit_copy_mode();
                                }
                                // k — курсор вверх (к старым сообщениям)
                                KeyCode::Up | KeyCode::Char('k') => {
                                    app.move_copy_cursor(-1);
                                    if let Some(screen) = app_screen(terminal, app) {
                                        app.ensure_copy_cursor_visible(&screen);
                                    }
                                }
                                // j — курсор вниз (к новым сообщениям)
                                KeyCode::Down | KeyCode::Char('j') => {
                                    app.move_copy_cursor(1);
                                    if let Some(screen) = app_screen(terminal, app) {
                                        app.ensure_copy_cursor_visible(&screen);
                                    }
                                }
                                // PageUp / PageDown — на страницу
                                KeyCode::PageUp => {
                                    if let Some(screen) = app_screen(terminal, app) {
                                        let h = screen.chat_inner.height as isize;
                                        app.move_copy_cursor(-h);
                                        app.ensure_copy_cursor_visible(&screen);
                                    }
                                }
                                KeyCode::PageDown => {
                                    if let Some(screen) = app_screen(terminal, app) {
                                        let h = screen.chat_inner.height as isize;
                                        app.move_copy_cursor(h);
                                        app.ensure_copy_cursor_visible(&screen);
                                    }
                                }
                                // Home — в самое начало буфера
                                KeyCode::Home => {
                                    app.copy_cursor = Some(0);
                                    if let Some(screen) = app_screen(terminal, app) {
                                        scroll_chat_top(app, &screen);
                                    }
                                }
                                // End — в самый конец буфера
                                KeyCode::End => {
                                    let last = app.buffers.active().messages.len().saturating_sub(1);
                                    app.copy_cursor = Some(last);
                                    app.go_to_the_newest();
                                }
                                // Space / Enter — переключить выделение на курсоре
                                KeyCode::Char(' ') | KeyCode::Enter => {
                                    if let Some(cursor) = app.copy_cursor {
                                        app.toggle_copy_selection(cursor);
                                    } else if let Some(screen) = app_screen(terminal, app) {
                                        // Курсор ещё не установлен — используем
                                        // верхнее видимое сообщение.
                                        let buf = app.buffers.active();
                                        let h = screen.chat_inner.height as usize;
                                        let (start, _) = buf.visible_window(h);
                                        app.copy_cursor = Some(start);
                                        app.toggle_copy_selection(start);
                                    }
                                }
                                // a — выделить всё
                                KeyCode::Char('a') => {
                                    let buf = app.buffers.active();
                                    for i in 0..buf.messages.len() {
                                        app.copy_selection.insert(i);
                                    }
                                }
                                KeyCode::Char('c') => {
                                    let n = app.copy_selection.len();
                                    let result = app.copy_selected(true);
                                    app.exit_copy_mode();
                                    app.buffers.push_message(
                                        0,
                                        copy_mode_report(n, "с форматированием", &result),
                                    );
                                }
                                KeyCode::Char('p') => {
                                    let n = app.copy_selection.len();
                                    let result = app.copy_selected(false);
                                    app.exit_copy_mode();
                                    app.buffers.push_message(
                                        0,
                                        copy_mode_report(n, "без форматирования", &result),
                                    );
                                }
                                _ => {}
                            }
                            continue;
                        }

                        // Фокус на ростере — навигация по списку контактов
                        if app.focus == FocusTarget::Roster {
                            // Left/Right/Enter на заголовке — про сворачивание
                            // группы; раньше match'а, иначе Enter открыл бы чат,
                            // а Left увёл бы фокус в строку ввода.
                            if app.handle_group_header_key(key.code) {
                                continue;
                            }
                            match key.code {
                                // Вся навигация — одним шагом в `App`: здесь её
                                // не проверить ни одним тестом, а заголовки
                                // ломались ровно потому, что никто не мог
                                // посмотреть, куда уйдёт каретка.
                                KeyCode::Up => app.move_roster_selection(RosterMove::Up),
                                KeyCode::Down => app.move_roster_selection(RosterMove::Down),
                                KeyCode::Home => app.move_roster_selection(RosterMove::Home),
                                KeyCode::End => app.move_roster_selection(RosterMove::End),
                                KeyCode::Enter => {
                                    let (_, idx) = build_grouped_roster(app);
                                    if let Some(Some(key)) = idx.get(app.roster_selected) {
                                        if !app.open_roster_contact(key) {
                                            active_chat_log_mut(app).push(
                                                "ℹ Contact is gone — nothing to open".into(),
                                            );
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

                        // Фокус на списке участников комнаты
                        if app.focus == FocusTarget::Occupants {
                            match key.code {
                                KeyCode::Up => {
                                    let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
                                    let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
                                    if total == 0 { continue; }
                                    if app.occupants_selected > 0 {
                                        app.occupants_selected -= 1;
                                        if app.occupants_selected < app.occupants_offset {
                                            app.occupants_offset = app.occupants_selected;
                                        }
                                    } else {
                                        // Wrap to last
                                        app.occupants_selected = total.saturating_sub(1);
                                        let vis = app.occupants_visible_height.get().max(1);
                                        app.occupants_offset = total.saturating_sub(vis);
                                    }
                                }
                                KeyCode::Down => {
                                    let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
                                    let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
                                    if total == 0 { continue; }
                                    if app.occupants_selected + 1 < total {
                                        app.occupants_selected += 1;
                                        let vis = app.occupants_visible_height.get();
                                        if vis > 0 && app.occupants_selected >= app.occupants_offset + vis {
                                            app.occupants_offset = app.occupants_selected.saturating_add(1).saturating_sub(vis);
                                        }
                                    } else {
                                        app.occupants_selected = 0;
                                        app.occupants_offset = 0;
                                    }
                                }
                                KeyCode::Home => {
                                    app.occupants_selected = 0;
                                    app.occupants_offset = 0;
                                }
                                KeyCode::End => {
                                    let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
                                    let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
                                    if total == 0 { continue; }
                                    app.occupants_selected = total.saturating_sub(1);
                                    let vis = app.occupants_visible_height.get().max(1);
                                    app.occupants_offset = total.saturating_sub(vis);
                                }
                                KeyCode::Enter => {
                                    // Личный разговор — та же дорога, что у
                                    // клика по строке участников.
                                    let room_jid =
                                        app.buffers.active().jid.clone().unwrap_or_default();
                                    let occ = app.room_occupants
                                        .get(&room_jid)
                                        .and_then(|v| v.get(app.occupants_selected))
                                        .cloned();
                                    if let Some(occ) = occ {
                                        app.open_occupant_chat(&room_jid, &occ);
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

                        // ── FZF completion popup (перед match, чтобы
                        // Enter/Esc/Tab не уходили в основную обработку) ──
                        if app.completion_popup.is_some() {
                            match key.code {
                                KeyCode::Enter | KeyCode::Tab => {
                                    app.handle_tab(false);
                                    continue;
                                }
                                KeyCode::Esc => {
                                    app.cancel_completion();
                                    app.tab_state = None;
                                    continue;
                                }
                                KeyCode::Up => {
                                    app.completion_move(CompletionMove::Up);
                                    continue;
                                }
                                KeyCode::Down => {
                                    app.completion_move(CompletionMove::Down);
                                    continue;
                                }
                                // Страница и края списка. До 2026-12-22 их здесь
                                // не было вовсе: клавиша попадала в `_ =>`, попап
                                // закрывался вместе с фильтром, а чат под ним
                                // прокручивался страницу — вместо списка.
                                KeyCode::PageUp => {
                                    app.completion_move(CompletionMove::PageUp);
                                    continue;
                                }
                                KeyCode::PageDown => {
                                    app.completion_move(CompletionMove::PageDown);
                                    continue;
                                }
                                KeyCode::Home => {
                                    app.completion_move(CompletionMove::Home);
                                    continue;
                                }
                                KeyCode::End => {
                                    app.completion_move(CompletionMove::End);
                                    continue;
                                }
                                KeyCode::Backspace => { app.completion_filter_pop(); continue; }
                                KeyCode::Char('u')
                                    if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    app.completion_filter_clear();
                                    continue;
                                }
                                KeyCode::Char(c) => { app.completion_filter_push(c); continue; }
                                _ => {
                                    app.cancel_completion();
                                    app.tab_state = None;
                                }
                            }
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
                                // Hotlist — список, а не разговор: Enter открывает
                                // тот его пункт, что стоит напротив середины
                                // панели, а если список короче панели и до середины
                                // не доходит — верхний, то есть самый «громкий» по
                                // счётчику. `submit_input` не зовём намеренно и при
                                // неполном вводе: адресат у списка чужой (последняя
                                // цель), так что Enter отправил бы реплику не туда,
                                // а в открытый разговор она уйдёт вторым Enter —
                                // поле ввода переход не стирает. Команду это не
                                // касается: у неё адресата нет (см.
                                // [`App::command_pending`]).
                                if !app.command_pending()
                                    && app.buffers.active().kind
                                        == crate::buffer::BufferKind::Hotlist
                                {
                                    let target = app_screen(terminal, app).and_then(|screen| {
                                        let middle =
                                            screen.chat_inner.y + screen.chat_inner.height / 2;
                                        let line = crate::ui::message_at_point(
                                            app,
                                            &screen,
                                            screen.chat_inner.x,
                                            middle,
                                        )
                                        .unwrap_or_default();
                                        app.hotlist_target_at(line)
                                    });
                                    if let Some(idx) = target {
                                        app.activate_buffer(idx);
                                        app.focus = FocusTarget::Input;
                                        continue;
                                    }
                                }
                                // Enter по строке незнакомцев = «это мой
                                // собеседник, заводи чат». Строка при этом из
                                // списка уходит: с открытым чатом реплики едут
                                // в чат, а не в список.
                                // То же для незнакомцев: Enter разворачивает
                                // приславшего их в разговор, а не отправляет текст
                                // в чужой контакт (адресат — предыдущая цель, как в
                                // Hotlist). Команду пропускаем: у неё адресата нет.
                                if !app.command_pending()
                                    && app.buffers.active().kind
                                        == crate::buffer::BufferKind::Strangers
                                {
                                    let target = app_screen(terminal, app).and_then(|screen| {
                                        let middle =
                                            screen.chat_inner.y + screen.chat_inner.height / 2;
                                        let line = crate::ui::message_at_point(
                                            app,
                                            &screen,
                                            screen.chat_inner.x,
                                            middle,
                                        )
                                        .unwrap_or_default();
                                        app.stranger_jid_at(line).map(str::to_string)
                                    });
                                    if let Some(jid) = target {
                                        app.open_stranger_chat(&jid);
                                        continue;
                                    }
                                }
                                // Выдача `/search`: прыжок к совпадению напротив
                                // середины панели. Здесь гейт важнее всего — в
                                // выдаче строк-совпадений десятки, и пока под
                                // серединой стоит хоть одна (а она стоит почти
                                // всегда), Enter прыгал вместо исполнения набранной
                                // команды, и вкладка не закрывалась никогда (Ш30).
                                if !app.command_pending()
                                    && app.buffers.active().kind
                                        == crate::buffer::BufferKind::Search
                                {
                                    let hit = app_screen(terminal, app).and_then(|screen| {
                                        let middle =
                                            screen.chat_inner.y + screen.chat_inner.height / 2;
                                        crate::ui::message_at_point(
                                            app,
                                            &screen,
                                            screen.chat_inner.x,
                                            middle,
                                        )
                                        .and_then(|line| app.search_item_at_line(line))
                                    });
                                    if let Some((jid, ts)) = hit {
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
                            KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT)
                                && app.ui.newline_modifier != NewlineModifier::Alt =>
                            {
                                submit_input(app, &xmpp_cmd_tx);
                            }
                            // Enter с настроенным модификатором → новая строка
                            // (по умолчанию Shift; под tmux можно Alt или Ctrl)
                            KeyCode::Enter
                                if match app.ui.newline_modifier {
                                    NewlineModifier::Shift => {
                                        key.modifiers.contains(KeyModifiers::SHIFT)
                                    }
                                    NewlineModifier::Alt => {
                                        key.modifiers.contains(KeyModifiers::ALT)
                                    }
                                    NewlineModifier::Ctrl => {
                                        key.modifiers.contains(KeyModifiers::CONTROL)
                                    }
                                } =>
                            {
                                app.input.input(key);
                                app.tab_state = None;
                                app.on_typed(&xmpp_cmd_tx);
                            }
                            // Переключение буферов (Ctrl+Tab / Ctrl+PgUp-Dn / Alt+N/P)
                            // ДО скролла — Ctrl+PageUp/PageDown должны
                            // переключать буферы, а не скроллить чат.
                            KeyCode::Tab
                                if key.modifiers.contains(KeyModifiers::CONTROL)
                                    && !key.modifiers.contains(KeyModifiers::SHIFT) =>
                            {
                                app.exit_search();
                                app.buffers.next(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::BackTab if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                app.exit_search();
                                app.buffers.prev(false);
                                app.current_target = app.buffers.active().jid.clone();
                            }
                            KeyCode::Tab
                                if key.modifiers
                                    == (KeyModifiers::CONTROL | KeyModifiers::SHIFT) =>
                            {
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
                            // Страница и стрелки — жесты прокрутки, а что
                            // именно они делают, решает `ui.keys.*`: под tmux
                            // стрелки — единственное, что долетает до клиента
                            // вместо колеса, и человек настраивает их в ленту,
                            // не переписывая разбор клавиш.
                            KeyCode::PageUp
                            | KeyCode::PageDown
                            | KeyCode::Up
                            | KeyCode::Down => {
                                let (action, dir) = match key.code {
                                    KeyCode::PageUp => (app.ui.keys.page, ScrollDir::Up),
                                    KeyCode::PageDown => (app.ui.keys.page, ScrollDir::Down),
                                    KeyCode::Up => (app.ui.keys.up, ScrollDir::Up),
                                    _ => (app.ui.keys.down, ScrollDir::Down),
                                };
                                let page = matches!(key.code, KeyCode::PageUp | KeyCode::PageDown);
                                // Панель нужна только ленте: прогулка по истории
                                // ввода и смена вкладки от неё не зависят.
                                let screen = if action == ScrollAction::Chat {
                                    app_screen(terminal, app)
                                } else {
                                    None
                                };
                                // Страница = высота панели: прокрутка отмеряется
                                // строками экрана, а прежние «10 строк» на рваной
                                // истории листали полэкрана или два.
                                let lines = match screen.as_ref() {
                                    Some(s) if page => s.chat_inner.height as usize,
                                    _ => 1,
                                };
                                let outcome = run_scroll_action(app, screen.as_ref(), action, dir, lines);
                                if outcome == ScrollOutcome::PassToInput {
                                    app.completion_popup = None;
                                    app.tab_state = None;
                                    app.input.input(key);
                                    app.on_typed(&xmpp_cmd_tx);
                                }
                            }
                            // Home/End — прыжок в начало/конец буфера
                            KeyCode::Home => {
                                // Не «первое сообщение», а начало истории так,
                                // чтобы панель осталась полна: первое сообщение
                                // вполне переносится на несколько строк экрана.
                                if let Some(screen) = app_screen(terminal, app) {
                                    scroll_chat_top(app, &screen);
                                }
                            }
                            KeyCode::End => {
                                app.go_to_the_newest();
                            }
                            // Esc — сначала отменить прогулку по истории
                            // (вернуть припаркованный черновик), и только если
                            // отменять нечего — фокус на ростер или участников
                            // комнаты.
                            KeyCode::Esc if app.focus == FocusTarget::Input => {
                                if !app.cancel_history_walk() {
                                    if app.buffers.active().kind == BufferKind::Muc {
                                        app.focus = FocusTarget::Occupants;
                                    } else {
                                        app.focus = FocusTarget::Roster;
                                    }
                                }
                            }
                            // Menu / Shift+F10 — контекстное меню с клавиатуры
                            // над тем, на чём стоит каретка: контактом ростера,
                            // участником комнаты, а при фокусе на вводе — самым
                            // свежим сообщением. Прежний вариант якорил меню в
                            // правый верхний угол ленты, то есть открывал его над
                            // первым попавшимся сообщением, и предлагал одни и те
                            // же пять пунктов над всем подряд.
                            KeyCode::Menu | KeyCode::F(10) => {
                                if let Ok(size) = terminal.size() {
                                    let area = Rect::new(0, 0, size.width, size.height);
                                    open_context_menu_here(app, area);
                                }
                            }
                            // Ctrl+F — поиск по буферу
                            KeyCode::Char('f')
                                if key.modifiers.contains(KeyModifiers::CONTROL)
                                    && !app.search_active =>
                            {
                                app.begin_search("");
                            }
                            // Alt+Q — процитировать последнее сообщение
                            KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::ALT) => {
                                app.quote_last_message();
                            }
                            // Tab-completion (fzf-попап)
                            // Когда попап уже открыт — Tab обрабатывается в
                            // fzf-блоке выше. Здесь только открытие нового.
                            KeyCode::Tab if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                                app.handle_tab(false); // open popup
                            }
                            KeyCode::Tab => {
                                // Shift+Tab — тоже открытие
                                app.handle_tab(true);
                            }
                            // Ctrl+U — очистить поле ввода (readline-овское
                            // «kill line»). Без отдельной ветки байт 0x15 — а
                            // crossterm декодирует его именно как `Char('u')` с
                            // CONTROL — уходил в catch-all, textarea его молча
                            // глотала, и следующий ввод печатался поверх
                            // залипшего текста: tmux-стенд собирал из четырёх
                            // команд одну (`/mam fillgaps/mam fillgaps lonely/…`)
                            // и прогон падал на недодождавшейся вкладке.
                            // Фильтр fzf-попапа чистится Ctrl+U выше, по своему
                            // пути; сюда попап уже не доходит.
                            KeyCode::Char('u')
                                if key.modifiers.contains(KeyModifiers::CONTROL) =>
                            {
                                app.completion_popup = None;
                                app.tab_state = None;
                                app.input.clear();
                                app.on_typed(&xmpp_cmd_tx);
                            }
                            // Всё остальное → textarea
                            _ => {
                                app.completion_popup = None;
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
                Event::Resize(width, height) => {
                    resize_watch.note(width, height);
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
            app.save_state();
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
