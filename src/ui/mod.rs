//! Рендеринг TUI: лэйаут, табы, меню, чат, ростер, мышь.
//!
//! Выделено из `app/mod.rs` в ходе рефакторинга.
//! Импортирует `App` и другие типы из `crate::app`.

use std::process::Command as StdCommand;
use std::time::{Duration, Instant};

use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    buffer::{CellDiffOption, CellWidth},
    layout::{Constraint, Direction, Layout, Margin, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};
use xmpp_parsers::jid::Jid;

use crate::app::*;
use crate::buffer::{Buffer, BufferKind, BufferManager};
use crate::spell::{SpellCheckResult, SpellChecker};
use crate::theme::Theme;
use crate::xmpp::bare_key;

pub fn screen_layout(
    area: Rect,
    tab_visible: bool,
    roster_width: u16,
    input_height: u16,
) -> Screen {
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

/// Ширина, в которую переносится текст чата.
///
/// Равна внутренней ширине панели целиком: переносит строки
/// [`crate::wrap::wrap_lines`], у которого инвариант «ни одна выходящая строка
/// не шире переданной ширины» держится на каждом графеме. Прежний столбец
/// запаса компенсировал другое: `WordWrapper` у ratatui решает, пора ли
/// переносить, по ширине слова, набранного *до* текущего символа, а финальный
/// `flush` делает без проверки ширины — широкий графем (эмодзи, CJK) последним
/// словом выталкивал строку на ячейку дальше панели, и последний символ
/// сообщения рисовался поверх правой рамки, то есть съедался вместе с ней.
///
/// Перенос обязаны измерять этой же шириной и [`chat_viewport`], и hit-test
/// мыши, и прокрутка, иначе геометрия окна разъедется с рисованием.
pub fn chat_text_width(pane_width: u16) -> u16 {
    pane_width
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
    // Окно и его геометрия — из того же места, откуда рендер берёт строки:
    // другая арифметика означала бы клик не в то сообщение. Строки считаются
    // после переноса, поэтому одно сообщение вполне занимает несколько
    // строк экрана.
    let (start, end) = buf.visible_window(inner.height as usize);
    let text_width = chat_text_width(inner.width) as usize;
    let vp = chat_viewport(
        buf,
        start,
        end,
        inner.height as usize,
        buf.cut,
        &|idx| chat_row_height(app, idx, text_width),
    );
    let visible = &vp.rows[vp.rows.partition_point(|(i, _)| *i < vp.first)..];
    // Строки, отсечённые снизу (`cut`), на экране отсутствуют: под панелью их
    // нет, а в окне они есть, и без вычеты клик по последней строке попал бы в
    // сообщение, которое не показано.
    let shown: usize = visible
        .iter()
        .map(|(_, r)| r)
        .sum::<usize>()
        .saturating_sub(buf.cut);
    // Верх окна срезан на `offset` строк — рисование смещено на них же.
    let natural = usize::from(y - inner.top()) + vp.offset;
    if natural >= shown {
        return None;
    }
    let mut acc = 0usize;
    for (idx, r) in visible {
        acc += r;
        if natural < acc {
            return Some(*idx);
        }
    }
    visible.last().map(|(i, _)| *i)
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

    let screen = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    );
    let scroll_lines = app.ui.mouse.scroll_lines.max(1) as usize;

    // Окно дополнения — оверлей поверх таб-бара, ростера и чата, поэтому его
    // колесо разбирается раньше всех: колесо над списком кандидатов листает
    // кандидатов, а не ленту за окном. Клики внутрь окна не разбираются —
    // список выбирают клавишами, а Enter по каретке и так применяет то, что
    // видно. Мимо окна колесо уходит обычным путём (скролл ленты/ростера).
    if app.completion_popup.is_some()
        && contains(completion_popup_rect(app, area), m.column, m.row)
    {
        match m.kind {
            MouseEventKind::ScrollDown => app.completion_wheel(scroll_lines as isize),
            MouseEventKind::ScrollUp => app.completion_wheel(-(scroll_lines as isize)),
            _ => {}
        }
        return;
    }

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
            MouseEventKind::ScrollDown => switch_buffer(app, true),
            MouseEventKind::ScrollUp => switch_buffer(app, false),
            _ => {}
        }
        return;
    }

    // События в основной области (ростер + чат)
    let in_roster = contains(screen.roster, m.column, m.row);
    let in_chat = contains(screen.chat, m.column, m.row);
    if in_roster || in_chat {
        let is_muc = app.buffers.active().kind == BufferKind::Muc;
        match m.kind {
            // Левый клик по ростеру/участникам
            MouseEventKind::Down(MouseButton::Left) if in_roster => {
                if is_muc {
                    // Участники комнаты: клик по строке, как клик по
                    // ростеру, открывает личный разговор; строка при этом
                    // и выбирается — вернуться сюда кареткой после
                    // переключения на вкладку комнаты.
                    let room_jid = app.buffers.active().jid.clone().unwrap_or_default();
                    if let Some(idx) = occupant_index_at(app, &screen, m.column, m.row) {
                        if let Some(occ) = app
                            .room_occupants
                            .get(&room_jid)
                            .and_then(|v| v.get(idx))
                            .cloned()
                        {
                            app.occupants_selected = idx;
                            app.open_occupant_chat(&room_jid, &occ);
                        }
                    }
                } else {
                    // Ростер: контакт открывает разговор, заголовок сворачивает
                    // группу. Строку отдаёт [`roster_row_at`] — та же функция
                    // меряет её меню, рисованию и стрелкам клавиатуры; раньше
                    // клик сам считал индекс по сырому `roster_offset` и после
                    // прокрутки за край попадал на контакт ниже нарисованного.
                    match roster_row_at(app, &screen, m.column, m.row) {
                        Some((_, RosterRow::Header(group))) => {
                            // Каретку ставит сам `toggle_roster_group`:
                            // сворачивание — на заголовок, разворачивание —
                            // на первый контакт группы.
                            app.toggle_roster_group(&group);
                        }
                        Some((idx, RosterRow::Contact(key))) => {
                            // Контакт мог исчезнуть между отрисовкой и кликом
                            // (unsubscribed, /remove в другой вкладке) — тогда
                            // каретку ставить не на что.
                            let opened = app.open_roster_contact(&key);
                            if opened {
                                app.roster_selected = idx;
                            }
                        }
                        None => {}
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
            // Колесо над лентой чата. Жест принадлежит ленте всегда: человек,
            // крутящий архив, не обязан знать, на чём стоит фокус, и тем более
            // уводить его `Esc`, чтобы колесо начало листать чат. Прогулка по
            // истории ввода переехала на Ctrl+колесо и осталась на ↑/↓ — её
            // назначает `ui.keys.*`, там же её можно вернуть на голое колесо
            // (под tmux без `mouse` колесо и есть ↑/↓, см. docs/design/OPTIONS.md).
            k @ (MouseEventKind::ScrollDown | MouseEventKind::ScrollUp) if in_chat => {
                let action = if m.modifiers.contains(KeyModifiers::CONTROL) {
                    app.ui.keys.ctrl_wheel
                } else {
                    app.ui.keys.wheel
                };
                let dir = if k == MouseEventKind::ScrollUp {
                    ScrollDir::Up
                } else {
                    ScrollDir::Down
                };
                run_scroll_action(app, Some(&screen), action, dir, scroll_lines);
            }
            // Скролл в правой панели (ростер или участники)
            MouseEventKind::ScrollDown if in_roster => {
                if is_muc {
                    let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
                    let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
                    let vis = screen.roster_inner.height.saturating_sub(3).max(1) as usize;
                    let max_offset = total.saturating_sub(vis);
                    if app.occupants_offset < max_offset {
                        app.occupants_offset = usize::min(app.occupants_offset + scroll_lines, max_offset);
                    }
                } else {
                    let total = with_grouped_roster(app, |items, _| items.len());
                    let vis = screen.roster_inner.height.saturating_sub(3).max(1) as usize;
                    let max_offset = total.saturating_sub(vis);
                    if app.roster_offset < max_offset {
                        app.roster_offset = usize::min(app.roster_offset + scroll_lines, max_offset);
                    }
                }
            }
            MouseEventKind::ScrollUp if in_roster => {
                if is_muc {
                    app.occupants_offset = app.occupants_offset.saturating_sub(scroll_lines);
                } else {
                    app.roster_offset = app.roster_offset.saturating_sub(scroll_lines);
                }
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
    let kind = buf.kind.icon();
    let unread = if buf.unread > 0 {
        format!(" ({})", buf.unread)
    } else {
        String::new()
    };
    let label = format!(
        "{prefix}{kind}{}{unread}",
        truncate_chars(&buf.title, max_title)
    );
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
    tab_window(
        &tab_widths(app, max_title),
        app.buffers.active,
        term_cols as usize,
    )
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
    for (i, buf) in app
        .buffers
        .tab_items()
        .enumerate()
        .skip(first)
        .take(last - first)
    {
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
    // Незнакомцы: строка — это обещанный разговор, а не текст о нём. Ветка до
    // URL и JID: в превью встречается и ссылка, и адрес, и клик по ним открыл
    // бы не тот буфер, который человек видел на строке.
    if app.buffers.active().kind == BufferKind::Strangers {
        let jid = app.stranger_jid_at(msg_idx).map(str::to_string);
        if let Some(jid) = jid {
            app.open_stranger_chat(&jid);
        }
        return;
    }
    // Hotlist: строка списка — это сам разговор, а не текст о нём. Ветку ставим
    // до URL и JID: в предпросмотре встречается и ссылка, и адрес собеседника,
    // и клик по ним открыл бы не тот буфер, который человек видел на строке.
    if app.buffers.active().kind == BufferKind::Hotlist {
        if let Some(idx) = app.hotlist_target_at(msg_idx) {
            app.activate_buffer(idx);
            app.focus = FocusTarget::Input;
        }
        return;
    }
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
            word.contains('@')
                && !word.starts_with("http")
                && col >= *start
                && col < *start + *width
        })
        // Слово берётся из напечатанной строки, а там JID стоит в префиксе
        // сообщения — то есть в угловых скобках (`<friend@host>`) и с пунктуацией
        // рядом. Без снятия обрамления «Reply» сделал бы адресатом значение,
        // которое парсер станций отвергает, и сообщение не ушло бы никуда.
        .map(|(_, _, word)| {
            word.trim_matches(|c| matches!(c, '<' | '>' | ',' | '.' | ':' | ';' | ')'))
        })
        .filter(|word| is_addressable(word))
        .map(|word| word.to_string())
}

/// Слово-ошибка под курсором мыши (колонки терминала), если словарь его не
/// знает. Строится над [`words_in_cells`], а не над
/// [`SpellChecker::check_line`]: тот отдаёт **байтовые** смещения, а мышь
/// приходит колонками — на строке с иероглифами или кириллицей до слова
/// байтовая арифметика тыкнулась бы в чужое слово.
///
/// Обрамление снимается, иначе клик по «helo,» добавил бы в словарь «helo,» и
/// слово осталось бы отмечено ошибкой. Набор снимаемых символов шире, чем у
/// [`find_jid_in_line`], и намеренно: адрес может содержать `!'` или `(smile)`
/// в локальной части, а орфографическое написание — нет.
///
/// Слово без единой буквы (метка времени, голое число) не предлагается: словарь
/// зовёт его ошибкой, а предложить человеку нечего.
pub fn misspelled_word_in_line(line: &str, col: usize, checker: &SpellChecker) -> Option<String> {
    words_in_cells(line)
        .into_iter()
        .find(|(start, width, _)| col >= *start && col < *start + *width)
        .map(|(_, _, word)| {
            word.trim_matches(|c| {
                matches!(
                    c,
                    '<' | '>' | ',' | '.' | ':' | ';' | '!' | '?' | '(' | ')' | '[' | ']' | '"'
                        | '\'' | '{' | '}'
                )
            })
        })
        .filter(|word| word.chars().any(char::is_alphabetic))
        .filter(|word| matches!(checker.check(word), SpellCheckResult::Misspelled))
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
        let prog = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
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

/// Ширина контекстного меню по умолчанию — нижняя граница. Одна константа на
/// рендер и хит-тест: рендер рисовал 22 колонки, хит-тест принимал 20, и клик
/// по правому краю закрывал меню вместо выбора пункта.
pub const MENU_WIDTH: u16 = 22;

/// Потолок ширины. Пункты «Remove from roster…» и «Reply to alice@example.org»
/// в дефолтные 22 колонки не влезают, а меню, разросшееся на пол-экрана,
/// закрыло бы то, над чем человек работал: подпись длиннее потолка обрезается
/// [`truncate_chars`].
pub const MENU_MAX_WIDTH: u16 = 30;

/// Ширина меню по его пунктам: рамка с двух сторон (2 колонки) плюс отметка
/// выбора «▸ » (2) плюс самый длинный пункт. Меряет в колонках, а не в символах
/// — кириллический ник в подписи стоит двух колонок.
pub fn menu_width(items: &[MenuItem]) -> u16 {
    let longest = items
        .iter()
        .map(|it| Span::raw(it.label.as_str()).width())
        .max()
        .unwrap_or(0);
    (longest + 4).clamp(usize::from(MENU_WIDTH), usize::from(MENU_MAX_WIDTH)) as u16
}

/// Прямоугольник меню в экранных координатах: его рисует `render_context_menu`
/// и по нему же попадает хит-тест. Прижат к краю экрана, а не улетает за него.
pub fn menu_rect(menu: &ContextMenu, screen: Rect) -> Rect {
    let width = menu_width(&menu.items);
    let height = menu.items.len() as u16 + 2; // рамка сверху и снизу
    Rect {
        x: menu.x.min(screen.width.saturating_sub(width)),
        y: menu.y.min(screen.height.saturating_sub(height)),
        width,
        height,
    }
}

/// Части строки журнала — кто сказал и что. Единственный разбор формата
/// «[чч:мм] [комната] <отправитель> тело»: его спрашивают и дедуп архива
/// ([`line_to_message_key`]), и контекстное меню (кому отвечать, кого цитировать,
/// чей ник копировать). Два разборщика разъехались бы на первом же маркере —
/// `🕰️`, `✓`, метке OpenPGP, — и меню стало бы врать про отправителя ровно там,
/// где дедуп ещё работает.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatLine<'a> {
    /// Отправитель, как напечатан в угловых скобках: bare-адрес в 1-на-1, ник в
    /// комнате, `me` в своих строках.
    pub sender: &'a str,
    /// Текст после «> ».
    pub body: &'a str,
}

/// Разобрать строку журнала; `None` — строка не реплика (тема конференции,
/// служебная пометка клиента, строка статуса).
pub fn chat_line(line: &str) -> Option<ChatLine<'_>> {
    let line = line.trim_start();
    let line = line.strip_prefix(BACKFILL_MARK).unwrap_or(line);
    // Галочка XEP-0184 прилетает в начало той же строки. Если её не снять,
    // подтверждённое сообщение перестанет узнавать собственную копию из
    // архива и MAM-backfill выложит его вторым экземпляром.
    let line = line.strip_prefix("✓ ").unwrap_or(line);
    let after_bracket = line.strip_prefix('[').and_then(|rest| {
        rest.find(']')
            .map(|close| (close, &rest[close + 1..]))
    })?;
    let (close_bracket, after_bracket) = after_bracket;
    // Префикс до первой `]` обязан выглядеть как метка времени: строки,
    // которые пишет клиент сам («[MAM] …», «[!] …»), не сообщения и дедупить
    // ими архив нельзя.
    if !timestamp_prefix_ok(&line[..close_bracket + 1]) {
        return None;
    }
    let open_angle = after_bracket.find('<')?;
    // Между меткой и тегом отправителя не может быть произвольного текста: там
    // стоит маркер архивной выкладки (`🕰️`), метка OpenPGP и — для комнаты —
    // тег `[room@conference]`. Всё прочее (например, тема конференции, где
    // кто-то написал «<me> ok») сообщением не является, а разборщить такой
    // текст в пару (sender, body) — значит молча подавить настоящую реплику.
    if !sender_tag_prefix_ok(&after_bracket[..open_angle]) {
        return None;
    }
    let close_angle = after_bracket[open_angle..].find('>')? + open_angle;
    // Тело — после «> » (`format_chat_line`). Строка может обрываться сразу за
    // скобкой, поэтому `get`, а не срез: срез за границей — panic, а текст
    // строк частично приходит с сервера.
    let body = after_bracket.get(close_angle + 2..)?;
    let raw_sender = &after_bracket[open_angle + 1..close_angle];
    // Пустой отправитель — не сообщение (тема конференции пишется как
    // «[..] <...>» без никнейма); ключ с пустым отправителем склеил бы
    // несвязанные строки в одну.
    if raw_sender.is_empty() {
        return None;
    }
    Some(ChatLine { sender: raw_sender, body })
}

/// Строка списка (ростер, участники) под курсором: окно рисования —
/// `[offset.min(total-1), offset.min(total-1) + высота панели)`, ровно то, что
/// рисует панель. Сырой `offset` брал хит-тест клика раньше, и после прокрутки
/// за нижний край он попадал на строку на несколько контактов ниже той, по
/// которой человек кликнул.
fn list_row_index(total: usize, offset: usize, inner: Rect, y: u16) -> Option<usize> {
    let from = offset.min(total.saturating_sub(1));
    let idx = from.checked_add(usize::from(y - inner.top()))?;
    (idx < total).then_some(idx)
}

/// Строка ростера под точкой вместе с её индексом: рисование, стрелки клавиатуры
/// и клик обязаны смотреть на одну и ту же строку.
pub fn roster_row_at(app: &App, screen: &Screen, x: u16, y: u16) -> Option<(usize, RosterRow)> {
    let inner = screen.roster_inner;
    if !contains(inner, x, y) {
        return None;
    }
    let rows = roster_rows(app);
    let idx = list_row_index(rows.len(), app.roster_offset, inner, y)?;
    Some((idx, rows.into_iter().nth(idx)?))
}

/// Индекс участника комнаты под точкой — та же дорога, что у ростера.
pub fn occupant_index_at(app: &App, screen: &Screen, x: u16, y: u16) -> Option<usize> {
    let inner = screen.roster_inner;
    if !contains(inner, x, y) {
        return None;
    }
    let room = app.buffers.active().jid.as_deref().unwrap_or("");
    let total = app.room_occupants.get(room).map_or(0, |v| v.len());
    list_row_index(total, app.occupants_offset, inner, y)
}

/// Что стоит под курсором в кликнутой строке: ссылка, адрес и слово, которого
/// словарь не знает. Считается один раз при открытии меню по колонке клика —
/// executing пункт позже по той же колонке значило бы зависеть от того, успел ли
/// лог сдвинуться.
#[derive(Debug, Default)]
struct LineHit {
    url: Option<String>,
    jid: Option<String>,
    misspelled: Option<String>,
    fixes: Vec<String>,
}

fn line_hit(app: &App, raw: &str, col: usize) -> LineHit {
    let misspelled = app
        .spell_checker
        .as_ref()
        .and_then(|checker| misspelled_word_in_line(raw, col, checker));
    // Исправления — только если словарь правда что-то знает. Разница с «Add to
    // dictionary» не косметика: неизвестное слово словарь часто не может поправить
    // вовсе (опечатка дальше редакционного расстояния до любого варианта), и пункт
    // обещал бы список, которого нет.
    let fixes = match (app.spell_checker.as_ref(), misspelled.as_deref()) {
        (Some(checker), Some(word)) => checker.suggestions(word),
        _ => Vec::new(),
    };
    LineHit {
        url: find_url_in_line(raw, col),
        jid: find_jid_in_line(raw, col),
        misspelled,
        fixes,
    }
}

/// Хост ссылки — для подписи пункта «Open …». Человек выбирает глазами, а не
/// верит на слово пункту «Open in Browser», который над строкой без ссылки
/// отказывал молча.
fn link_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .trim_end_matches(':');
    (!host.is_empty()).then(|| host.to_string())
}

/// На что указывает точка `(x, y)`. Единый хит-тест правого клика и клавиши
/// меню: два места, решающих это порознь, обязательно разъехались бы — меню по
/// клавише уже открывалось в другом углу, чем то, на что смотрел человек.
fn menu_subject(
    app: &App,
    screen: &Screen,
    x: u16,
    y: u16,
    msg: Option<usize>,
    hit: &LineHit,
) -> MenuSubject {
    if contains(screen.roster_inner, x, y) {
        let room = app.buffers.active().jid.as_deref().unwrap_or("").to_string();
        if app.buffers.active().kind == BufferKind::Muc {
            return match occupant_index_at(app, screen, x, y) {
                Some(i) => match app.room_occupants.get(&room).and_then(|v| v.get(i)) {
                    Some(occ) => MenuSubject::Occupant {
                        room,
                        occupant: occ.clone(),
                    },
                    None => MenuSubject::Empty,
                },
                None => MenuSubject::Empty,
            };
        }
        return match roster_row_at(app, screen, x, y) {
            Some((_, RosterRow::Contact(key))) => MenuSubject::Contact { key },
            Some((_, RosterRow::Header(name))) => MenuSubject::Group {
                collapsed: app.roster_collapsed.contains(name.as_str()),
                name,
            },
            None => MenuSubject::Empty,
        };
    }
    match msg.and_then(|idx| active_chat_log(app).get(idx).cloned()) {
        Some(raw) => message_subject(app, &raw, hit),
        None => MenuSubject::Empty,
    }
}

/// Меню над строкой журнала: кто её написал, что на неё ответить.
fn message_subject(app: &App, raw: &str, hit: &LineHit) -> MenuSubject {
    let buf = app.buffers.active();
    let room = buf.kind == BufferKind::Muc;
    // Отвечать можно только туда, где есть кому: в Hotlist, Search, Status и
    // Debug строки — текст о разговорах, а не сам разговор.
    let conversation = matches!(buf.kind, BufferKind::Chat | BufferKind::Muc);
    let peer = buf.jid.clone();
    let parts = chat_line(raw);
    let sender = parts.as_ref().map(|p| p.sender.to_string());
    // Тега нет — цитируем и копируем весь текст строки без метки времени.
    let body = Some(match parts.as_ref() {
        Some(p) => p.body.to_string(),
        None => line_text(raw).to_string(),
    });
    // Своя строка комнаты — та, где ник совпал с нашим: участник с ником `me`
    // своей строкой не был бы, а `<me>` в 1-на-1 — это мы.
    let own = match sender.as_deref() {
        Some("me") => true,
        Some(nick) => room
            && peer
                .as_deref()
                .and_then(|room_jid| app.room_nicks.get(room_jid))
                .is_some_and(|mine| mine == nick),
        None => false,
    };
    let reply_to = if !conversation {
        None
    } else if room {
        let room_jid = peer.clone().unwrap_or_default();
        match sender.as_deref().filter(|_| !own) {
            Some(nick) => {
                let addr = format!("{room_jid}/{nick}");
                if is_addressable(&addr) { Some(addr) } else { Some(room_jid) }
            }
            None => Some(room_jid),
        }
    } else {
        // В 1-на-1 адрес под курсором важнее отправителя: в тексте стоит чужой
        // JID, человек кликает по нему именно затем, чтобы написать ему.
        hit.jid
            .clone()
            .filter(|jid| is_addressable(jid))
            // Тег без «@» — это ник, а не адрес: «alice» парсится доменом, и
            // станза ушла бы на домен с именем `alice`.
            .or_else(|| sender.clone().filter(|s| s.contains('@') && is_addressable(s)))
            .or(peer)
    };
    MenuSubject::Message {
        sender,
        body,
        own,
        room,
        reply_to,
    }
}

/// Пункты меню над [`MenuSubject`] — только те, что применимы к нему. Пункт, за
/// которым следует отказ, хуже отсутствующего: он учит человека, что отказ —
/// это нормально, и он перестаёт верить любому пункту.
fn menu_items(app: &App, subject: &MenuSubject, hit: &LineHit) -> Vec<MenuItem> {
    let mut items = Vec::new();
    match subject {
        MenuSubject::Empty => {}
        MenuSubject::Message { sender, own, room, reply_to, .. } => {
            items.push(MenuItem::new("Copy text", MenuAction::CopyFormatted));
            items.push(MenuItem::new("Copy raw", MenuAction::CopyRaw));
            if let Some(url) = hit.url.as_deref() {
                items.push(MenuItem::new("Copy link", MenuAction::CopyLink));
                let label = match link_host(url) {
                    Some(host) => format!("Open {host}"),
                    None => "Open in browser".to_string(),
                };
                items.push(MenuItem::new(label, MenuAction::OpenUrl));
            } else if hit.jid.is_some() {
                items.push(MenuItem::new("Copy JID", MenuAction::CopyJid));
            }
            if let Some(addr) = reply_to.as_deref() {
                items.push(MenuItem::new(
                    format!("Reply to {}", reply_label(app, addr, *room, sender.as_deref())),
                    MenuAction::Reply,
                ));
            }
            if *room {
                if let Some(nick) = sender.as_deref().filter(|_| !own) {
                    items.push(MenuItem::new(
                        format!("Mention @{}", truncate_chars(nick, 12)),
                        MenuAction::Mention,
                    ));
                    items.push(MenuItem::new("Search in room", MenuAction::SearchSender));
                    items.push(MenuItem::new("Copy nick", MenuAction::CopyName));
                }
            }
            items.push(MenuItem::new("Quote", MenuAction::Quote));
        }
        MenuSubject::Contact { key } => {
            let Some(entry) = app.roster.get(key) else {
                return items;
            };
            items.push(MenuItem::new("Open chat", MenuAction::OpenChat));
            if entry.display != entry.jid {
                items.push(MenuItem::new("Copy name", MenuAction::CopyName));
            }
            items.push(MenuItem::new("Copy JID", MenuAction::CopyJid));
            if app.buffers.find_by_jid(&entry.jid).is_some() {
                items.push(MenuItem::new("Close tab", MenuAction::CloseChat));
            }
            items.push(MenuItem::new("Remove from roster…", MenuAction::RemoveContact));
        }
        MenuSubject::Group { collapsed, name: _ } => items.push(MenuItem::new(
            if *collapsed { "Expand group" } else { "Collapse group" },
            MenuAction::ToggleGroup,
        )),
        MenuSubject::Occupant { occupant, .. } => {
            let nick = truncate_chars(&occupant.nick, 12);
            items.push(MenuItem::new("Open chat", MenuAction::OpenChat));
            items.push(MenuItem::new(
                format!("Mention @{nick}"),
                MenuAction::Mention,
            ));
            items.push(MenuItem::new("Search in room", MenuAction::SearchSender));
            items.push(MenuItem::new("Copy nick", MenuAction::CopyName));
            if occupant.jid.is_some() {
                items.push(MenuItem::new("Copy JID", MenuAction::CopyJid));
            }
        }
    }
    if !hit.fixes.is_empty() {
        items.push(MenuItem::new("Suggest fixes", MenuAction::SuggestWords));
    }
    if hit.misspelled.is_some() {
        items.push(MenuItem::new("Add to dictionary", MenuAction::AddWord));
    }
    items
}

/// Краткая, но честная подпись адресата в пункте «Reply to …»: ник в комнате,
/// адрес — в 1-на-1; комната без ника остаётся комнатой.
fn reply_label(app: &App, addr: &str, room: bool, sender: Option<&str>) -> String {
    let _ = app;
    if !room {
        return addr.to_string();
    }
    match sender {
        // Комнатный адрес — это `room/nick`: если ник в конце совпал, в подписи
        // показываем его, а не адрес целиком.
        Some(nick) if addr.ends_with(&format!("/{nick}")) => format!("@{}", truncate_chars(nick, 12)),
        _ => "the room".to_string(),
    }
}

/// Показать контекстное меню в позиции (x, y) — координаты терминала. Границу
/// экрана накладывается [`menu_rect`], а не здесь: иначе рендер и хит-тест
/// разошлись бы по x (здесь сидела константа 58 вместо реальной ширины).
///
/// Меню показывается только когда нашёлся пункт: над пустым местом ленты,
/// полем ввода или рамкой их нет вовсе, и меню из одних отказов учило бы
/// человека промахиваться.
pub fn show_context_menu(x: u16, y: u16, app: &mut App, screen: Rect) {
    let menu = &mut app.context_menu;
    // Сброс до разбора: открытое ранее меню не имеет права оставить адресат,
    // ссылку или слово, которые кликнутой строкой не подтвердились.
    menu.visible = false;
    menu.items.clear();
    menu.selected = 0;
    menu.subject = MenuSubject::Empty;
    menu.target = None;
    menu.line = None;
    menu.spell_word = None;
    menu.x = x;
    menu.y = y;

    let layout = screen_layout(
        screen,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(screen.height),
    );
    let msg = message_at_point(app, &layout, x, y);
    let col = usize::from(x.saturating_sub(layout.chat_inner.x));
    let raw = msg.and_then(|idx| active_chat_log(app).get(idx).cloned());
    let hit = raw.as_deref().map(|line| line_hit(app, line, col)).unwrap_or_default();
    let subject = menu_subject(app, &layout, x, y, msg, &hit);
    let items = menu_items(app, &subject, &hit);
    if items.is_empty() {
        return;
    }
    let menu = &mut app.context_menu;
    menu.subject = subject;
    menu.items = items;
    // Таргет («Copy JID»/«Copy link»/«Open …») — только то, что под курсором
    // сейчас: иначе адрес кочевал из открытого меню в открытое.
    menu.target = hit.url.clone().or_else(|| hit.jid.clone());
    // «Copy raw» печатает строку как напечатана, «Copy text» и «Quote» вычитают
    // из неё тело.
    menu.line = raw;
    menu.spell_word = hit.misspelled;
    menu.visible = true;
}

/// Открыть контекстное меню с клавиатуры — над тем, на чём стоит каретка:
/// выделенным контактом ростера, выделенным участником комнаты, а при фокусе на
/// вводе самым свежим видимым сообщением.
pub fn open_context_menu_here(app: &mut App, area: Rect) {
    let screen = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    );
    let (x, y) = match app.focus {
        FocusTarget::Roster => {
            let total = roster_rows(app).len();
            let from = app.roster_offset.min(total.saturating_sub(1));
            let row = app.roster_selected.min(total.saturating_sub(1));
            let line = (row - from).min(usize::from(screen.roster_inner.height.saturating_sub(1)))
                as u16;
            (
                screen.roster_inner.x.saturating_add(1),
                screen.roster_inner.top().saturating_add(line),
            )
        }
        FocusTarget::Occupants => {
            let room = app.buffers.active().jid.as_deref().unwrap_or("");
            let total = app.room_occupants.get(room).map_or(0, |v| v.len());
            let from = app.occupants_offset.min(total.saturating_sub(1));
            let row = app.occupants_selected.min(total.saturating_sub(1));
            let line = (row - from)
                .min(usize::from(screen.roster_inner.height.saturating_sub(1)))
                as u16;
            (
                screen.roster_inner.x.saturating_add(1),
                screen.roster_inner.top().saturating_add(line),
            )
        }
        FocusTarget::Input => (
            screen.chat_inner.x.saturating_add(1),
            last_message_row(app, &screen)
                .unwrap_or_else(|| screen.chat_inner.bottom().saturating_sub(1)),
        ),
    };
    show_context_menu(x, y, app, area);
}

/// Строка, на которой кончается самое свежее видимое сообщение, либо `None`,
/// если строк журнала в окне нет вовсе. Сообщений может быть меньше, чем строк
/// панели: якорь обязан уйти к последнему сообщению, иначе меню открылось бы над
/// пустотой и не нашёл бы ни одного пункта.
fn last_message_row(app: &App, screen: &Screen) -> Option<u16> {
    let inner = screen.chat_inner;
    if inner.height == 0 {
        return None;
    }
    let buf = app.buffers.active();
    let (start, end) = buf.visible_window(inner.height as usize);
    let text_width = chat_text_width(inner.width) as usize;
    let vp = chat_viewport(
        buf,
        start,
        end,
        inner.height as usize,
        buf.cut,
        &|idx| chat_row_height(app, idx, text_width),
    );
    let visible = &vp.rows[vp.rows.partition_point(|(i, _)| *i < vp.first)..];
    let shown: usize = visible
        .iter()
        .map(|(_, r)| r)
        .sum::<usize>()
        .saturating_sub(buf.cut);
    if shown == 0 {
        return None;
    }
    let line = shown.saturating_sub(vp.offset).saturating_sub(1);
    Some(inner.top().saturating_add(line as u16))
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

/// Текст кликнутый строки без обрамления отрисовки — то, что кладёт «Copy text»
/// и что цитирует «Quote». Берётся из subject, а не переизвлекается из `line`:
/// лог мог сдвинуться между кликом и выбором пункта.
fn menu_body(app: &App) -> Option<String> {
    match &app.context_menu.subject {
        MenuSubject::Message { body, .. } => body.clone(),
        _ => None,
    }
}

/// Адрес пункта «Copy JID»: адрес под курсором, отправитель строки, JID
/// контакта либо раскрытый сервером JID участника.
fn menu_jid(app: &App) -> Option<String> {
    match &app.context_menu.subject {
        MenuSubject::Message { sender, .. } => app
            .context_menu
            .target
            .clone()
            .filter(|target| is_addressable(target))
            .or_else(|| sender.clone().filter(|s| is_addressable(s))),
        MenuSubject::Contact { key } => app.roster.get(key).map(|entry| entry.jid.clone()),
        MenuSubject::Occupant { occupant, .. } => occupant.jid.clone(),
        _ => None,
    }
}

/// Читаемое имя пункта «Copy name»: имя из ростера, ник участника, отправитель
/// строки. Ник, а не адрес: в комнате адрес участника часто скрыт.
fn menu_name(app: &App) -> Option<String> {
    match &app.context_menu.subject {
        MenuSubject::Contact { key } => app.roster.get(key).map(|entry| entry.display.clone()),
        MenuSubject::Occupant { occupant, .. } => Some(occupant.nick.clone()),
        MenuSubject::Message { sender, .. } => sender.clone(),
        _ => None,
    }
}

/// Копирование с слышимым итогом: чем текст ушёл в буфер (или почему не ушёл) —
/// строкой в лог активного чата. Обещание `/copy` («неудача видна, а не молчит»)
/// исполняется здесь; молчаливый `let _ =` из старой версии и был причиной жалоб
/// «копируется, а вставить нечего».
fn copy_reported(app: &mut App, text: &str) {
    let result = copy_to_clipboard(text);
    active_chat_log_mut(app).push(clipboard_report(text, &result));
}

/// Выполнить действие контекстного меню.
pub fn execute_menu_action(action: MenuAction, app: &mut App) {
    match action {
        MenuAction::CopyFormatted => {
            // Текст сообщения, а не строка целиком: метка времени и тег
            // отправителя — обрамление отрисовки, в буфере обмена им не место.
            match menu_body(app) {
                Some(text) => copy_reported(app, &strip_markdown(&text)),
                None => active_chat_log_mut(app)
                    .push("ℹ Nothing under the cursor — clipboard untouched".into()),
            }
        }
        MenuAction::CopyRaw => match app.context_menu.line.clone() {
            Some(text) => copy_reported(app, &text),
            None => active_chat_log_mut(app)
                .push("ℹ Nothing under the cursor — clipboard untouched".into()),
        },
        MenuAction::CopyLink => {
            let url = app
                .context_menu
                .target
                .clone()
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"));
            match url {
                Some(url) => copy_reported(app, &url),
                None => active_chat_log_mut(app)
                    .push("ℹ No link under the cursor — clipboard untouched".into()),
            }
        }
        MenuAction::CopyJid => match menu_jid(app) {
            Some(jid) => copy_reported(app, &jid),
            None => active_chat_log_mut(app).push("ℹ No address here — clipboard untouched".into()),
        },
        MenuAction::CopyName => match menu_name(app) {
            Some(name) => copy_reported(app, &name),
            None => active_chat_log_mut(app).push("ℹ No name here — clipboard untouched".into()),
        },
        MenuAction::Reply => {
            // Адресат — тот, кто написал кликнутую строку (в комнате `room/nick`,
            // XEP-0045 §7.5), а не «что-то под курсором»: ссылка не имеет права
            // молча менять получателя, отправитель строки — обязан.
            let target = match &app.context_menu.subject {
                MenuSubject::Message { reply_to, .. } => reply_to.clone(),
                _ => None,
            };
            match target {
                Some(target) if is_addressable(&target) => {
                    app.current_target = Some(target.clone());
                    active_chat_log_mut(app).push(format!("→ Reply to {target}"));
                }
                Some(target) => active_chat_log_mut(app)
                    .push(format!("ℹ {target} is not a JID — recipient unchanged")),
                None => active_chat_log_mut(app)
                    .push("ℹ No recipient here — recipient unchanged".into()),
            }
        }
        MenuAction::Mention => {
            let nick = match &app.context_menu.subject {
                MenuSubject::Occupant { occupant, .. } => Some(occupant.nick.clone()),
                MenuSubject::Message { sender, own, .. } => sender.clone().filter(|_| !*own),
                _ => None,
            };
            match nick {
                Some(nick) => app.insert_mention(&nick),
                None => active_chat_log_mut(app)
                    .push("ℹ Nobody to mention here — input unchanged".into()),
            }
        }
        MenuAction::Quote => {
            let quote = match &app.context_menu.subject {
                MenuSubject::Message { sender, body, .. } => {
                    Some((sender.clone(), body.clone().unwrap_or_default()))
                }
                _ => None,
            };
            match quote {
                Some((sender, body)) => app.quote_message(sender.as_deref(), &body),
                None => active_chat_log_mut(app)
                    .push("ℹ Nothing to quote — clicked outside a message".into()),
            }
        }
        MenuAction::OpenUrl => {
            let url = app.context_menu.target.clone();
            if let Some(url) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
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
        MenuAction::OpenChat => {
            let subject = app.context_menu.subject.clone();
            match subject {
                MenuSubject::Contact { key } => {
                    if app.open_roster_contact(&key) {
                        app.focus = FocusTarget::Input;
                    } else {
                        active_chat_log_mut(app)
                            .push("ℹ Contact is gone — nothing to open".into());
                    }
                }
                MenuSubject::Occupant { room, occupant } => {
                    app.open_occupant_chat(&room, &occupant);
                    app.focus = FocusTarget::Input;
                }
                _ => active_chat_log_mut(app)
                    .push("ℹ Nothing to open here".into()),
            }
        }
        MenuAction::CloseChat => {
            let jid = match &app.context_menu.subject {
                MenuSubject::Contact { key } => app.roster.get(key).map(|entry| entry.jid.clone()),
                MenuSubject::Occupant { occupant, .. } => occupant.jid.clone(),
                _ => None,
            };
            match jid.as_deref().and_then(|jid| app.buffers.find_by_jid(jid)) {
                Some(idx) => {
                    if app.close_buffer(idx) {
                        active_chat_log_mut(app).push("→ Conversation closed".into());
                    }
                }
                None => active_chat_log_mut(app)
                    .push("ℹ No conversation open for this contact".into()),
            }
        }
        MenuAction::RemoveContact => {
            // Удаление из ростера необратимо и уносит историю, поэтому пункт не
            // совершает его по клику: подставляет команду в пустую строку ввода,
            // а Enter человека подтверждает. Черновик сдвигать нельзя — текст
            // человека дороже пункта меню.
            let jid = match &app.context_menu.subject {
                MenuSubject::Contact { key } => app.roster.get(key).map(|entry| entry.jid.clone()),
                _ => None,
            };
            match jid {
                Some(jid) if app.input.is_empty() => {
                    app.input.insert_str(format!("/roster remove {jid}"));
                    app.focus = FocusTarget::Input;
                    // П.7: клик по пункту — уже первое из двух действий,
                    // поэтому взводит подтверждение сразу: иначе мышь получила
                    // бы три шага (клик, Enter, ещё Enter) там, где до этого
                    // было два. Ростер по RFC 6121 хранит bare jid, им же
                    // ключуется слот; если сервер всё же пришлёт адрес с
                    // ресурсом, сверка с `handle_command` не совпадёт и
                    // клиент просто спросит ещё раз — лишний Enter, не
                    // потерянная история.
                    app.pending_removal = Some(jid.clone());
                    active_chat_log_mut(app)
                        .push(format!("→ Press Enter to remove {jid}"));
                }
                Some(_) => active_chat_log_mut(app).push(
                    "ℹ Draft in the input — remove not staged".into(),
                ),
                None => active_chat_log_mut(app)
                    .push("ℹ No contact under the cursor — roster untouched".into()),
            }
        }
        MenuAction::ToggleGroup => {
            let group = match &app.context_menu.subject {
                MenuSubject::Group { name, .. } => Some(name.clone()),
                _ => None,
            };
            match group {
                Some(group) => app.toggle_roster_group(&group),
                None => active_chat_log_mut(app)
                    .push("ℹ No group under the cursor".into()),
            }
        }
        MenuAction::SearchSender => {
            let term = match &app.context_menu.subject {
                MenuSubject::Occupant { occupant, .. } => Some(occupant.nick.clone()),
                MenuSubject::Message { sender, own, .. } => sender.clone().filter(|_| !*own),
                _ => None,
            };
            match term {
                Some(term) => app.begin_search(&term),
                None => active_chat_log_mut(app)
                    .push("ℹ Nothing to search for here".into()),
            }
        }

        MenuAction::AddWord => {
            // Слово помнится с момента открытия меню: переизвлекать его по
            // колонке здесь значило бы зависеть от того, успел ли лог сдвинуться
            // между кликом и выбором пункта.
            let outcome = match (app.context_menu.spell_word.clone(), app.spell_checker.as_mut()) {
                (Some(word), Some(checker)) => Some((word.clone(), checker.add_word(&word))),
                // Слово не помнилось — значит меню открыто на пустом месте либо
                // словарь выключили, пока меню висело. Отказ вслух.
                _ => None,
            };
            match outcome {
                Some((word, Ok(()))) => {
                    active_chat_log_mut(app).push(format!("→ Added \"{word}\" to the dictionary"));
                }
                Some((_, Err(e))) => active_chat_log_mut(app).push(format!("⚠ {e}")),
                None => active_chat_log_mut(app).push(
                    "ℹ No misspelled word under the cursor — dictionary untouched".into(),
                ),
            }
        }
        MenuAction::SuggestWords => {
            // Варианты пересчитываются здесь, а не помнятся с открытия меню:
            // `suggestions` — самый дорогой ход словаря (поиск по редакционным
            // расстояниям), и держать его результат в меню значило бы держать
            // удвоенное состояние ровно пока меню висит открытым. Слово при этом
            // помнится (`spell_word`) — переизвлекать его по колонке нельзя: лог
            // мог успеть сдвинуться между кликом и выбором пункта.
            let outcome = match (app.context_menu.spell_word.clone(), app.spell_checker.as_ref()) {
                // Вариант первым: кортеж вычисляется слева направо, и иначе
                // `word` переезжал в него до того, как был одолжен `suggestions`.
                (Some(word), Some(checker)) => Some((checker.suggestions(&word), word)),
                // Слово не помнилось — меню открыто на пустом месте либо словарь
                // выключили, пока меню висело.
                _ => None,
            };
            match outcome {
                Some((fixes, word)) if !fixes.is_empty() => active_chat_log_mut(app).push(format!(
                    "→ \"{word}\" could be: {}",
                    fixes.join(", ")
                )),
                Some((_, word)) => active_chat_log_mut(app).push(format!(
                    "ℹ \"{word}\" — the dictionary has no corrections to offer"
                )),
                None => active_chat_log_mut(app).push(
                    "ℹ No misspelled word under the cursor — nothing to correct".into(),
                ),
            }
        }
    }
}

/// Сколько колонок терминала занимает клетка: собственная ширина либо
/// заявленная `ForcedWidth` — наш собственный способ сказать эмулятору, что
/// глиф шире, чем о нём думает `unicode-width` (см. `wrap::TermLines`).
fn cell_span(cell: &ratatui::buffer::Cell) -> u16 {
    let declared = match cell.diff_option {
        CellDiffOption::ForcedWidth(width) => width.get(),
        _ => 1,
    };
    cell.cell_width().max(1).max(declared)
}

/// Оверлей не имеет права стоять в чужой тени.
///
/// `Buffer::diff` после широкой клетки шагает через её продолжение
/// (`pos += cell_width - 1`, и ровно то же для `ForcedWidth`), поэтому клетку,
/// вставшую в это продолжение, он в поток не отдаёт никогда — собственный
/// `diff_option` не при чём: шаг задаёт сосед слева, а не сама клетка. Если
/// левый край оверлея попал в продолжение 2-широкого глифа, лежавшего под ним,
/// терминал продолжает показывать правую половинку глифа, а модель уверена,
/// что рамка нарисована: дыра, которую не смывает ни один следующий кадр
/// (только перерисовка экрана целиком). Стенд — tmux, панель 80×24,
/// `render-sim` — давал на этом 96 расхождений из 99 и ровно тот симптом
/// «съеденных последних символов», ради которого всё и затевалось.
///
/// Левый край чистим: клетка, чей глиф достаёт внутрь оверлея, обнуляется — её
/// правая половина всё равно под оверлеем, а пока глиф жив, запись в его
/// продолжение диффом недостижима. `reset` вместе с пробелом обязателен:
/// оставшаяся `ForcedWidth` шагала бы через рамку точно так же, как шагала.
///
/// Справа и снизу чистить нечего: `Clear` уже выровнял клетки внутри оверлея
/// по одной колонке, так что лезть внутрь может только сосед слева.
fn shield_overlay(frame: &mut Frame, area: Rect) {
    // Как далеко влево ещё может достать чужой глиф: 2 колонки у CJK, до 3 у
    // составных кластеров, которые мы размечаем `ForcedWidth`.
    const REACH: u16 = 3;
    let buf = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for back in 1..=REACH {
            let Some(x) = area.x.checked_sub(back) else { break };
            if cell_span(&buf[(x, y)]) > back {
                let cell = &mut buf[(x, y)];
                cell.reset();
                cell.set_symbol(" ");
                break;
            }
        }
    }
}

/// Отрисовать контекстное меню как popup-виджет.
pub fn render_context_menu(frame: &mut ratatui::Frame, app: &App) {
    let menu = &app.context_menu;
    // Геометрия — из menu_rect: тот же прямоугольник меряет хит-тест клика.
    let area = menu_rect(menu, frame.area());
    // Сколько колонок остаётся подписи: рамка с двух сторон плюс отметка выбора.
    let label_room = usize::from(area.width.saturating_sub(4));

    // Затемнение фона (Clear + полупрозрачный виджет)
    shield_overlay(frame, area);
    frame.render_widget(Clear, area);

    let items: Vec<ListItem> = menu
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let prefix = if i == menu.selected { "▸ " } else { "  " };
            // Выбран пункт или нет — решаем сами (List тут без собственного selection),
            // поэтому цвет вешаем на пункт, а не на highlight_style пустого списка.
            let style = if i == menu.selected {
                Style::default().fg(app.theme.menu_highlight)
            } else {
                Style::default().fg(app.theme.menu_item)
            };
            // Подпись обрезается здесь, а не молча на границе списка: `List`
            // режет по колонке без многоточия, и «Remove from roster…» терял бы
            // хвост без всякого вида.
            let label = truncate_chars(&item.label, label_room);
            ListItem::new(format!("{}{}", prefix, label)).style(style)
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .title(" Actions ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(app.theme.menu_border)),
    );

    frame.render_widget(list, area);
}

/// Прямоугольник для popup-завершения: обычное окно — центрированное, до 60
/// колонок и 12 строк; browse-окно справки — до 116 колонок и 26 строк.
/// Публичен, потому что о него проверяет попад колеса [`handle_mouse`].
///
/// Режим окна ([`PopupMode`]) читается из самого окна, а не
/// пересчитывается из строки ввода: два места, решающих это порознь,
/// обязательно разъехались бы — колесо листило бы не тот прямоугольник, который
/// нарисован (ровно та причина, по которой у ростера одна функция на навигацию
/// и рисунок).
pub fn completion_popup_rect(app: &App, frame_area: Rect) -> Rect {
    // Размер даёт режим окна. Страницы справки набраны в ~78 колонок: в
    // 60-колоночном окне предпросмотр показал бы начала слов вместо страницы.
    // Пикеру файлов та же колонка не нужна, зато нужны ширина под длинный путь
    // и строк побольше — в каталоге девять строк кончались бы на первом `sub/`.
    let (want_w, want_h) = match app.completion_popup.as_ref().map(|p| p.mode) {
        Some(PopupMode::Help(_)) => (116u16, 26u16),
        Some(PopupMode::Files) => (100u16, 18u16),
        _ => (60u16, 12u16),
    };
    let max_w = want_w.min(frame_area.width.saturating_sub(4));
    let max_h = want_h.min(frame_area.height.saturating_sub(4));
    let x = (frame_area.width.saturating_sub(max_w)) / 2;
    let y = (frame_area.height.saturating_sub(max_h)) / 2;
    Rect::new(x, y, max_w, max_h)
}

/// Прямоугольники browse-окна справки: список слева, предпросмотр справа. Оба
/// лежат внутрь рамки и над строкой фильтра — ровно те же три строки по высоте,
/// что отнимает [`CompletionPopup::visible_rows`], иначе страница клавиш и
/// реальный список разойдутся.
///
/// Публична ради теста: на узком терминале предпросмотр обязан исчезнуть
/// целиком (`width == 0`), а не съесть список.
pub fn help_browse_rects(area: Rect) -> (Rect, Rect) {
    let inner = Rect::new(
        area.x + 1,
        area.y + 1,
        area.width.saturating_sub(2),
        area.height.saturating_sub(3),
    );
    // Ниже 60 колонок предпросмотра не бывает: 30 из них съел бы список, а в
    // оставшиеся 30 не читается ни одна строка страницы.
    if inner.width < 60 {
        return (inner, Rect::ZERO);
    }
    let list_w = (inner.width / 3)
        .clamp(18, 40)
        .min(inner.width - 31);
    let list = Rect::new(inner.x, inner.y, list_w, inner.height);
    let preview = Rect::new(
        inner.x + list_w + 1,
        inner.y,
        inner.width - list_w - 1,
        inner.height,
    );
    (list, preview)
}

/// Отрисовать popup завершения (fzf-стиль).
pub fn render_completion_popup(frame: &mut ratatui::Frame, app: &App) {
    let popup = match &app.completion_popup {
        Some(p) => p,
        None => return,
    };

    let area = completion_popup_rect(app, frame.area());
    shield_overlay(frame, area);
    frame.render_widget(Clear, area);

    let filtered = popup.filtered();
    let n_total = popup.candidates.len();
    let n_filtered = filtered.len();
    // Высоту окна сообщает состоянию сам рисовальщик — по ней листают клавиши
    // и колесо (ростер делает ровно то же через `roster_visible_height`).
    let visible = CompletionPopup::visible_rows(area.height);
    app.popup_visible_rows.set(visible);
    let (start, end) = CompletionPopup::window_bounds(n_filtered, popup.scroll_offset, visible);
    // Заголовок называет режим: «Files» над списком путей человек читает иначе,
    // чем «Complete» над списком адресов, — и то и другое умещается в рамку.
    let kind = match popup.mode {
        PopupMode::Help(_) => "Help",
        PopupMode::Files => "Files",
        PopupMode::Completion => "Complete",
    };
    let title = if start > 0 || end < n_filtered {
        // Когда список не влезает, заголовок говорит, какое окно показано:
        // «Complete (100/100)» при девяти видимых строках читается как
        // обещание вывести все сто.
        format!(" {kind} ({n_filtered}/{n_total} · {start}-{}) ", end)
    } else {
        format!(" {kind} ({n_filtered}/{n_total}) ")
    };

    let popup_items: Vec<ListItem> = filtered[start..end]
        .iter()
        .enumerate()
        .map(|(row, c)| {
            let i = start + row;
            let prefix = if i == popup.selected { "▸ " } else { "  " };
            let style = if i == popup.selected {
                Style::default().fg(app.theme.menu_highlight)
            } else {
                Style::default().fg(app.theme.menu_item)
            };
            ListItem::new(format!("{prefix}{c}")).style(style)
        })
        .collect();

    let frame_block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(app.theme.menu_border));

    match &popup.mode {
        PopupMode::Help(source) => {
            // Список слева, страница справки справа — предпросмотр следует за
            // кареткой, потому что каретку двигает состояние, а эту строку
            // списка рисует оно же.
            let (list_rect, preview_rect) = help_browse_rects(area);
            frame.render_widget(frame_block, area);
            frame.render_widget(List::new(popup_items), list_rect);
            if preview_rect.width > 0 {
                let page = match filtered.get(popup.selected) {
                    None => "Nothing matches this filter. Backspace widens it, \
                             Esc closes this window."
                        .to_string(),
                    Some(candidate) => crate::help::browse_preview(
                        source,
                        candidate,
                        preview_rect.height as usize,
                        preview_rect.width as usize,
                    ),
                };
                frame.render_widget(
                    Paragraph::new(page)
                        .wrap(Wrap { trim: false })
                        .style(Style::default().fg(app.theme.menu_item)),
                    preview_rect,
                );
            }
        }
        // Дополнение и пикер файлов — один список на всю ширину рамки: предпросмотр
        // нужен странице справки, пути читаются сами по себе.
        _ => {
            frame.render_widget(List::new(popup_items).block(frame_block), area);
        }
    }

    // Рисуем строку фильтра внизу попапа
    let filter_area = Rect::new(
        area.x + 1,
        area.y + area.height.saturating_sub(2),
        area.width.saturating_sub(2),
        1,
    );
    let filter_display = match (&popup.mode, popup.filter.is_empty()) {
        // В browse-окне Enter ничего не исполняет — он кладёт готовую строчку
        // в поле ввода, и человек запускает её сам. Строка обязана это
        // говорить, а не обещать «Enter — и всё».
        (PopupMode::Help(_), true) => " Type to filter · Enter puts it in the input ".to_string(),
        (PopupMode::Help(_), false) => format!(" Filter: {} · Enter completes ", popup.filter),
        // В пикере Enter над каталогом не закрывает окно, а спускает в него —
        // об этом надо написано там, где человек держит палец над Enter.
        (PopupMode::Files, true) => {
            " Type to filter · Enter picks, a folder goes deeper ".to_string()
        }
        (PopupMode::Files, false) => {
            format!(" Filter: {} · Enter picks, a folder goes deeper ", popup.filter)
        }
        (PopupMode::Completion, true) => " Start typing to filter… ".to_string(),
        (PopupMode::Completion, false) => format!(" Filter: {} ", popup.filter),
    };
    frame.render_widget(
        Paragraph::new(filter_display)
            .style(Style::default().fg(app.theme.input_text)),
        filter_area,
    );
}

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

/// Маркер строки, приехавшей из архива (MAM) или из carbon: часы перед временем
/// отправки. Его пишут `IncomingMessage` / `OwnMessage`, его же узнаёт
/// `is_own_chat_line` — менять надо в одном месте.
pub const BACKFILL_MARK: &str = "🕰️ ";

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
    let parts = chat_line(line)?;
    Some((bare_key(parts.sender), parts.body.to_string()))
}

/// true, если префикс похож на метку времени, а не на служебную пометку:
/// метка всегда начинается с цифры года/часа, «[MAM]» и «[!] …» — нет.
fn timestamp_prefix_ok(prefix: &str) -> bool {
    prefix
        .strip_prefix('[')
        .unwrap_or(prefix)
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
}

/// true, если между первой `]` и `<` стоит только то, что клиент вставляет сам:
/// пробелы, эмодзи-маркеры и целиком сбалансированные скобки вроде
/// `[room@conference]`. ASCII-буквы вне скобок означают, что это текст
/// сообщения (тема, уведомление), а не заголовок реплики.
fn sender_tag_prefix_ok(prefix: &str) -> bool {
    let mut rest = prefix;
    loop {
        // Пробелы и не-ASCII (эмодзи-маркеры) пропускаем: в MUC-строке `🕰️`
        // стоит между временем и тегом комнаты. ASCII-пунктуацию не трогаем —
        // ведущая `[` здесь знак того, что дальше тег комнаты, её разбирает
        // ветка ниже.
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || !c.is_ascii());
        match rest.strip_prefix('[') {
            Some(after) => match after.find(']') {
                Some(close) => rest = &after[close + 1..],
                None => return false,
            },
            None => break,
        }
    }
    !rest
        .chars()
        .take_while(|c| *c != '<')
        .any(|c| c.is_ascii_alphabetic())
}

/// Извлечь отправителя из форматированной строки сообщения.
///
/// `[2020-01-01T00:00:00Z] 🕰️ 🔑 <bob@test> hello` → `"bob@test"`
/// `[12:34] <me> привет` → `"me"`
/// Если отправитель не найден — пустая строка.
pub fn parse_sender(msg: &str) -> &str {
    let msg = msg.trim_start();
    let msg = msg.strip_prefix(BACKFILL_MARK).unwrap_or(msg);
    if let Some(rest) = msg.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let after_bracket = &rest[close + 1..];
            if let Some(open_angle) = after_bracket.find('<') {
                let after_open = &after_bracket[open_angle + 1..];
                if let Some(close_angle) = after_open.find('>') {
                    return &after_open[..close_angle];
                }
            }
        }
    }
    ""
}

/// Идёт ли с текущей позиции итератора `tail`? Сам итератор НЕ двигается:
/// сверка делается по копии, окно ограничено длиной схемы (≤7 знаков), так что
/// копия `Peekable<Chars>` — это копирование указателя среза, а не чтения.
fn peek_tail(chars: &std::iter::Peekable<std::str::Chars<'_>>, tail: &str) -> bool {
    let mut probe = chars.clone();
    tail.chars().all(|c| probe.next() == Some(c))
}

/// Разобрать инлайн-маркдаун в стилизованные Spans.
///
/// Поддерживает:
/// - `**bold**` / `__bold__` → BOLD
/// - `*italic*` / `_italic_` → ITALIC
/// - `` `code` `` → code_style
/// - `[text](url)` → url_style
/// - голые http:// https:// xmpp: → url_style
pub fn parse_inline_md(
    text: &str,
    body_style: Style,
    code_style: Style,
    url_style: Style,
) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::new();
    let mut chars = text.chars().peekable();

    let flush = |plain: &mut String, spans: &mut Vec<Span<'static>>, style: Style| {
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
                            Some('*') if chars.peek() == Some(&'*') => {
                                chars.next();
                                break;
                            }
                            Some(c) => content.push(c),
                            None => {
                                // Съедены ровно две звёздочки открытия.
                                spans.push(Span::styled(format!("**{content}"), body_style));
                                content.clear();
                                break;
                            }
                        }
                    }
                    if !content.is_empty() {
                        spans.push(Span::styled(
                            content,
                            body_style.add_modifier(Modifier::BOLD),
                        ));
                    }
                } else {
                    flush(&mut plain, &mut spans, body_style);
                    let mut content = String::new();
                    loop {
                        match chars.next() {
                            Some('*') => break,
                            Some(c) => content.push(c),
                            None => {
                                spans.push(Span::styled(format!("*{content}"), body_style));
                                content.clear();
                                break;
                            }
                        }
                    }
                    if !content.is_empty() {
                        spans.push(Span::styled(
                            content,
                            body_style.add_modifier(Modifier::ITALIC),
                        ));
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
                        None => {
                            spans.push(Span::styled(format!("`{content}"), body_style));
                            content.clear();
                            break;
                        }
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
                        None => {
                            spans.push(Span::styled(format!("[{link_text}"), body_style));
                            link_text.clear();
                            break;
                        }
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
                // Схема угадывается ДО чтения токена: за `h` обязан встать
                // хвост `ttp://` или `ttps://`, за `x` — `mpp:`. Сверка идёт по
                // копии итератора на окне длиной со схему, а до конца токена
                // дочитывается только тот случай, где URL действительно начался.
                //
                // Порядок был обратный: токен съедался жадно целиком, а при
                // промахе итератор откатывался на шаг назад и символ уходил в
                // `plain`. На токене без пробелов это O(n²): каждый символ
                // перечитывал остаток. Входящая станция, усечённая капом до
                // 64 КиБ (П.17), — ровно такой токен; высота поисковой строки
                // меряется мимо кэша (`chat_row_height`) на каждый кадр, и
                // кадр переставал заканчиваться: ядро занято намертво,
                // клавиатура не читается, `/quit` не доходит.
                let scheme = if ch == 'h' {
                    ["ttp://", "ttps://"]
                } else {
                    ["mpp:", ""]
                };
                let matched = scheme
                    .into_iter()
                    .find(|tail| !tail.is_empty() && peek_tail(&chars, tail));
                match matched {
                    None => plain.push(ch),
                    Some(tail) => {
                        let mut url = String::from(ch);
                        url.push_str(tail);
                        for _ in tail.chars() {
                            chars.next();
                        }
                        while let Some(&c) = chars.peek() {
                            if c.is_whitespace() || c == ']' || c == ')' {
                                break;
                            }
                            url.push(c);
                            chars.next();
                        }
                        flush(&mut plain, &mut spans, body_style);
                        spans.push(Span::styled(url, url_style));
                    }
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
                        None => {
                            spans.push(Span::styled(format!("_{content}"), body_style));
                            content.clear();
                            break;
                        }
                    }
                }
                if !content.is_empty() {
                    spans.push(Span::styled(
                        content,
                        body_style.add_modifier(Modifier::ITALIC),
                    ));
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
                            Some('*') if chars.peek() == Some(&'*') => {
                                chars.next();
                                break;
                            }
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
            '`' => loop {
                match chars.next() {
                    Some('`') => break,
                    Some(c) => out.push(c),
                    None => break,
                }
            },
            '[' => {
                let mut link_text = String::new();
                let mut found_close = false;
                loop {
                    match chars.next() {
                        Some(']') => {
                            found_close = true;
                            break;
                        }
                        Some(c) => link_text.push(c),
                        None => {
                            out.push('[');
                            out.push_str(&link_text);
                            link_text.clear();
                            break;
                        }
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
            '_' => loop {
                match chars.next() {
                    Some('_') => break,
                    Some(c) => out.push(c),
                    None => break,
                }
            },
            _ => out.push(ch),
        }
    }

    out
}

/// Кандидаты в копировальщики. Текст всегда передаётся на stdin: письмо на
/// килобайты не должно упираться в лимит командной строки, а переводы строк —
/// переживать аккуратную передачу аргументом.
const CLIPBOARD_TERMUX: &[&str] = &["termux-clipboard-set"];
const CLIPBOARD_WL_COPY: &[&str] = &["wl-copy"];
/// `xsel` впереди `xclip` по замеру в живой X-сессии: `xclip` остаётся serving
/// процессом внутри цепочки вызвавшего — пока тот жив, буфер отдаётся, стоит
/// ему выйти, владение CLIPBOARD теряется и текст исчезает (проверено: `xclip`
/// — буфер пропал, `setsid` не спас; `xsel` пережил выход процесса). `xclip`
/// держим вторым: в среде без `xsel` текст всё равно жив, пока открыт клиент.
const CLIPBOARD_XSEL: &[&str] = &["xsel", "--clipboard", "--input"];
const CLIPBOARD_XCLIP: &[&str] = &["xclip", "-selection", "clipboard"];
const CLIPBOARD_PBCOPY: &[&str] = &["pbcopy"];

/// Край ожидания утилиты. Хозяин буфера обязан принять текст и уйти (`xclip` и
/// `wl-copy` форкаются ради владения буфером, родитель возвращается сразу),
/// поэтому молчащий дольше полсекунды процесс — чужой, и держать ради него
/// интерфейс смысла нет: убиваем и пробуем следующего кандидата.
const CLIPBOARD_WAIT: Duration = Duration::from_millis(500);

/// Чем ушло сообщение в буфер.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedVia {
    /// Нативная утилита приняла текст и вышла нулём — буфер обновлён.
    Tool(String),
    /// Утилит нет или все провалились, текст отправлен OSC 52. Дойдёт ли он —
    /// решает терминал и всё, что над ним (tmux, screen): в цепочке kitty+tmux
    /// escape тонет. Причина отказа утилит сохраняется — её надо видеть, когда
    /// копирование «не сработало».
    Osc52(String),
}

/// Кандидаты по переменным окружения, в порядке предпочтения. Функция чистая:
/// `var` приходит аргументом, иначе тестам пришлось бы драться за настоящее
/// окружение машины.
pub fn clipboard_tools(var: impl Fn(&str) -> Option<String>) -> Vec<&'static [&'static str]> {
    let given = |key: &str| matches!(var(key), Some(value) if !value.is_empty());
    let mut tools: Vec<&'static [&'static str]> = Vec::new();
    if given("TERMUX_VERSION") {
        tools.push(CLIPBOARD_TERMUX);
    }
    if cfg!(target_os = "macos") {
        tools.push(CLIPBOARD_PBCOPY);
    }
    if given("WAYLAND_DISPLAY") {
        tools.push(CLIPBOARD_WL_COPY);
    }
    if given("DISPLAY") {
        tools.push(CLIPBOARD_XSEL);
        tools.push(CLIPBOARD_XCLIP);
    }
    tools
}

/// Запустить одного кандидата: текст на stdin, ожидание с краем.
fn run_clipboard_tool(argv: &[&str], text: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;

    let program = match argv.first() {
        Some(program) => *program,
        None => return Err("empty clipboard command".to_string()),
    };
    let mut child = StdCommand::new(program)
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    // Записали — закрыли: `xclip` ждёт EOF, прежде чем объявить себя владельцем
    // буфера. Недописанный хвост был бы хуже отказа — буфер выглядел бы целым.
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program}: the text did not fit into the pipe"));
        }
        let _ = stdin.flush();
    }
    let deadline = Instant::now() + CLIPBOARD_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(match status.signal() {
                        Some(sig) => format!("{program}: died on signal {sig}"),
                        None => format!("{program}: exit code {}", status.code().unwrap_or(-1)),
                    })
                }
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{program}: silent for {} ms",
                        CLIPBOARD_WAIT.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program}: {e}"));
            }
        }
    }
}

/// Пробовать кандидатов по порядку. `Ok` — имя справившейся программы, `Err` —
/// сводка причин (старый `let _ =` глотал их все, и это был безмолвный провал).
fn copy_via_tools<'a>(tools: &[&'a [&'a str]], text: &str) -> Result<String, String> {
    let mut reasons: Vec<String> = Vec::new();
    for argv in tools {
        match run_clipboard_tool(argv, text) {
            Ok(()) => return Ok(argv[0].to_string()),
            Err(why) => reasons.push(why),
        }
    }
    Err(if reasons.is_empty() {
        "no clipboard tool for this environment".to_string()
    } else {
        reasons.join("; ")
    })
}

/// Отправить текст escape-последовательностью OSC 52. Наружу вынесено потому,
/// что тестовые обёртки (`tail-eater`, `render-sim`) проверяют реакцию терминала
/// именно на OSC, а не выбирают копировальщик: подмена их вызова на утилиту
/// молча обесценила бы эксперимент.
pub fn copy_via_osc52(text: &str) -> std::io::Result<()> {
    crossterm::execute!(
        std::io::stdout(),
        crossterm::clipboard::CopyToClipboard::to_clipboard_from(text)
    )
}

/// Скопировать текст: сначала нативные утилиты буфера (Wayland/X11/macOS/
/// Termux), OSC 52 — падение для окружений без них (чистый SSH, голый терминал).
///
/// Порядок именно такой потому, что OSC 52 зависит от терминала: `set-clipboard`
/// в tmux, `clipboard` в kitty, лимит длины — и ни один из них нельзя проверить
/// изнутри процесса, а утилита либо приняла текст, либо нет.
pub fn copy_to_clipboard(text: &str) -> Result<CopiedVia, String> {
    use std::io::IsTerminal;
    // Без терминала копировать некому: OSC 52 уйдёт в канал и исчезнет, а
    // запуск `xclip` из тестового бинарника переписал бы настоящий буфер
    // человека, который просто запустил `cargo test`.
    if !std::io::stdout().is_terminal() {
        return Err("no terminal attached".to_string());
    }
    let tools = clipboard_tools(|key| std::env::var(key).ok());
    let why_no_tool = match copy_via_tools(&tools, text) {
        Ok(tool) => return Ok(CopiedVia::Tool(tool)),
        Err(why) => why,
    };
    match copy_via_osc52(text) {
        Ok(()) => Ok(CopiedVia::Osc52(why_no_tool)),
        Err(e) => Err(format!("OSC 52, after {why_no_tool}: {e}")),
    }
}

/// Строка в лог по итогу копирования. Отдельная чистая функция — форма
/// сообщения проверяется тестом, который не трогает живой буфер обмена.
pub fn clipboard_report(text: &str, result: &Result<CopiedVia, String>) -> String {
    let chars = text.chars().count();
    match result {
        Ok(CopiedVia::Tool(tool)) => format!("✓ Copied {chars} chars via {tool}"),
        Ok(CopiedVia::Osc52(why)) => {
            format!("⚠ Sent {chars} chars as OSC 52 — the terminal must accept it ({why})")
        }
        Err(why) => format!("⚠ Nothing copied — {why}"),
    }
}

/// То же для режима выделения (`c`/`p`), где человек считает сообщения, а не
/// символы. Канал называется обязательно: галочка «Скопировано» без него
/// означала бы «мы отправили текст куда-то», а не «текст в буфере».
pub fn copy_mode_report(messages: usize, kind: &str, result: &Result<CopiedVia, String>) -> String {
    match result {
        Ok(CopiedVia::Tool(tool)) => {
            format!("✓ Скопировано {messages} сообщений ({kind}) через {tool}")
        }
        Ok(CopiedVia::Osc52(why)) => format!(
            "⚠ {messages} сообщений ({kind}) отправлено OSC 52 — терминал должен его принять ({why})"
        ),
        Err(why) => format!("⚠ Не скопировано — {why}"),
    }
}

#[cfg(test)]
mod tests_clipboard {
    use super::*;

    /// Окружение как список пар: тест не читает и не пишет `std::env` — иначе
    /// параллельные тесты дрались бы за `DISPLAY` всей машины.
    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| {
            owned
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    }

    /// Кандидаты для X11: сначала `xsel` (он переживает наш выход), `xclip` —
    /// запасной.
    #[test]
    fn an_x11_session_copies_with_xsel_and_keeps_xclip_behind_it() {
        assert_eq!(
            clipboard_tools(env(&[("DISPLAY", ":0")])),
            vec![
                &["xsel", "--clipboard", "--input"][..],
                &["xclip", "-selection", "clipboard"][..]
            ]
        );
    }

    /// Wayland не имеет права звать X-утилиты: без X-сервера они падают, и
    /// человек получает «не копируется» там, где работает `wl-copy`.
    #[test]
    fn a_wayland_session_asks_wl_copy_and_not_the_x_tools() {
        assert_eq!(
            clipboard_tools(env(&[("WAYLAND_DISPLAY", "wayland-0")])),
            vec![&["wl-copy"][..]]
        );
    }

    ///Termux — мобильный терминал: свои утилиты, и зовём их первыми.
    #[test]
    fn termux_copies_before_anything_desktop() {
        let tools = clipboard_tools(env(&[("TERMUX_VERSION", "0.118"), ("DISPLAY", ":0")]));
        assert_eq!(tools[0], &["termux-clipboard-set"][..], "{tools:?}");
    }

    /// Пустая переменная окружения — не сессия. `DISPLAY=` в окружении сервиса
    /// не должна рождать попытку запустить xclip в никуда.
    #[test]
    fn an_empty_variable_is_not_an_environment() {
        assert!(
            clipboard_tools(env(&[("DISPLAY", ""), ("WAYLAND_DISPLAY", "")])).is_empty(),
            "пустые переменные не окружение"
        );
    }

    /// Текст уходит утилите на stdin (не аргументом — длинное сообщение не
    /// должно упираться в лимит командной строки) и доходит целиком.
    #[test]
    fn the_text_is_handed_to_the_tool_on_stdin() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("clipboard");
        let cmdline = format!("cat > {}", file.display());
        let tools: [&[&str]; 1] = [&["sh", "-c", &cmdline]];

        let via = copy_via_tools(&tools, "привет, мир\nвторая строка").unwrap();

        assert_eq!(via, "sh", "отчёт называет справившуюся программу");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "привет, мир\nвторая строка",
            "буфер получил ровно текст сообщения, без обрамления"
        );
    }

    /// Нет `wl-copy` — должен получиться следующий кандидат, а не отказ.
    #[test]
    fn a_tool_that_is_not_installed_yields_to_the_next_one() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("clipboard");
        let cmdline = format!("cat > {}", file.display());
        let tools: [&[&str]; 2] = [
            &["xmpp-tui-definitely-not-a-real-tool"][..],
            &["sh", "-c", &cmdline][..],
        ];

        assert_eq!(copy_via_tools(&tools, "hello").unwrap(), "sh");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    }

    /// Все кандидаты мертвы — причина должна быть названа, а не проглочена
    /// (`let _ =` в старом коде и был тот самый безмолвный провал).
    #[test]
    fn when_every_tool_fails_the_copy_reports_why() {
        let tools: [&[&str]; 1] = [&["xmpp-tui-definitely-not-a-real-tool"][..]];
        let err = copy_via_tools(&tools, "hello").unwrap_err();
        assert!(
            err.contains("xmpp-tui-definitely-not-a-real-tool"),
            "отказ называет, кого именно не удалось запустить: {err}"
        );
    }

    /// Утилита, которая не выходит, не имеет права повесить интерфейс: её
    /// убивают по краю ожидания, и очередь идёт дальше.
    #[test]
    fn a_hanging_tool_is_killed_and_the_next_one_gets_a_turn() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("clipboard");
        let cmdline = format!("cat > {}", file.display());
        let tools: [&[&str]; 2] = [&["sh", "-c", "sleep 30"][..], &["sh", "-c", &cmdline][..]];

        let started = Instant::now();
        let via = copy_via_tools(&tools, "hello").unwrap();
        let took = started.elapsed();

        assert_eq!(via, "sh");
        assert!(
            took < std::time::Duration::from_secs(10),
            "зависшая утилита обязана быть убита, а не похоронить интерфейс: {took:?}"
        );
    }

    /// Успех называется: человек должен видеть, какой буфер получили, —
    /// терминал, tmux и X11 здесь три разных хозяина.
    #[test]
    fn the_report_names_the_tool_that_took_the_text() {
        let report = clipboard_report("hello", &Ok(CopiedVia::Tool("xclip".into())));
        assert_eq!(report, "✓ Copied 5 chars via xclip", "{report}");
    }

    /// OSC 52 — надежда на терминал, а не гарантия (в tmux + kitty цепочка
    /// рвётся). Такой итог — предупреждение с причиной, а не галочка.
    #[test]
    fn the_osc52_fallback_is_reported_as_a_warning_not_a_success() {
        let report = clipboard_report(
            "hello",
            &Ok(CopiedVia::Osc52("xclip: Cannot open display".into())),
        );
        assert!(report.starts_with("⚠"), "это не успех: {report}");
        assert!(report.contains("OSC 52"), "назван канал: {report}");
        assert!(report.contains("xclip"), "названа причина: {report}");
    }

    /// Обещание `/copy`: неудача слышна, а не безмолвна.
    #[test]
    fn a_failed_copy_is_audible() {
        let report = clipboard_report("hello", &Err("no terminal attached".into()));
        assert!(
            report.starts_with("⚠"),
            "пустой буфер обязан быть слышен: {report}"
        );
        assert!(
            report.contains("no terminal attached"),
            "и назвать причину: {report}"
        );
    }

    /// Режим выделения рапортовал «✓ Скопировано N сообщений», не спрашивая,
    /// дошёл ли текст. Теперь канал и отказ видны и там.
    #[test]
    fn the_copy_mode_report_tells_the_truth_too() {
        assert_eq!(
            copy_mode_report(
                3,
                "с форматированием",
                &Ok(CopiedVia::Tool("wl-copy".into()))
            ),
            "✓ Скопировано 3 сообщений (с форматированием) через wl-copy"
        );
        let failure = copy_mode_report(0, "без форматирования", &Err("nothing selected".into()));
        assert!(
            failure.starts_with("⚠") && failure.contains("nothing selected"),
            "пустое выделение не имеет права выглядеть успехом: {failure}"
        );
    }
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
        assert_eq!(
            strip_markdown("see [docs](https://docs.rs) here"),
            "see docs here"
        );
    }

    #[test]
    fn test_strip_markdown_bare_url() {
        assert_eq!(strip_markdown("https://example.org"), "https://example.org");
        assert_eq!(
            strip_markdown("visit https://example.org now"),
            "visit https://example.org now"
        );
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

/// Как выглядит строка `msg` поискового буфера: заголовок группы (`──`),
/// контекст (`┊`), совпадение (`→`/`←`, с подсветкой) либо обычная строка —
/// заголовок выдачи, пустая строка, разделитель.
///
/// Вынесено из ветки рендера, потому что высоту строки обязан мерить тот же
/// код, что её рисует. Совпадение рисуют `make_search_result_line` со временем
/// `format_ts_unix` (`ЧЧ:ММ`), а в буфере то же время лежит в настраиваемом
/// `format_stamp` (по умолчанию — RFC 3339), то есть нарисованная строка
/// заметно уже отложенной. Мерить её мерой `make_message_line` — значит
/// считать окно по одной ширине, а рисовать по другой.
fn search_display_lines(
    msg: &str,
    items: &[crate::history::SearchResultItem],
    theme: &Theme,
) -> Vec<Line<'static>> {
    let trimmed = msg.trim_start();
    if trimmed.starts_with("──") {
        vec![Line::from(Span::styled(
            msg.to_string(),
            Style::default()
                .fg(theme.chat_title)
                .add_modifier(Modifier::BOLD),
        ))]
    } else if trimmed.starts_with('┊') {
        vec![Line::from(Span::styled(
            msg.to_string(),
            Style::default()
                .fg(theme.chat_other)
                .add_modifier(Modifier::DIM),
        ))]
    } else if trimmed.starts_with('→') || trimmed.starts_with('←') {
        let body_part = msg.split("] ").nth(1).unwrap_or(msg);
        match items.iter().find(|item| body_part.contains(&item.body)) {
            Some(item) => vec![make_search_result_line(item, theme)],
            None => {
                let sender = parse_sender(msg);
                let bc = if sender == "me" || sender.is_empty() {
                    theme.chat_self
                } else {
                    theme.sender_color(sender)
                };
                make_message_line(msg, bc, theme)
            }
        }
    } else {
        make_message_line(msg, theme.chat_other, theme)
    }
}

/// Сколько строк экрана займёт строка буфера `idx` при переносе в `text_width`
/// — ровно те строки, которые нарисует параграф.
///
/// Своя арифметика «длина / ширина» для этого не годится в обе стороны:
/// перенос ищет границу слов, поэтому последнее слово лезет за край и уезжает
/// на строку позже (недооценка → `Paragraph` молча режет хвост сообщения), а
/// пробелы на границе переноса выбрасывает, отчего строк бывает меньше, чем
/// предсказывает целочисленное деление (переоценка → пустые строки там, где
/// можно было показать сообщение целиком).
///
/// Мера — [`crate::wrap::wrapped_height`], то есть ровно тот перенос, которым
/// чат потом рисуется: два независимых подсчёта одного переноса обязательно
/// разошлись бы, а расхождение — это отрезанные строки истории. `text_width` —
/// ширина из [`chat_text_width`], та же, которой рисует параграф.
///
/// Это единственная мера высоты чата: её же спрашивают окно показа
/// ([`chat_viewport`]), хит-тест мыши и прокрутка
/// ([`crate::app::scroll::scroll_chat`]). Ветка поиска мерится
/// [`search_display_lines`], а не `make_message_line` — см. её документацию.
pub fn chat_row_height(app: &App, idx: usize, text_width: usize) -> usize {
    // Режим поиска мимо кэша: высота зависит от набора совпадений, а он
    // живёт вне буфера и его поколение не двигает.
    if app.search_result_items.contains_key(&app.buffers.active) {
        return chat_row_height_uncached(app, idx, text_width);
    }
    let buf = app.buffers.active();
    let key = (buf.id, buf.gen, idx, text_width);
    if let Some(&h) = app.height_cache.borrow().get(&key) {
        return h as usize;
    }
    let h = chat_row_height_uncached(app, idx, text_width);
    // За гранью окна (сообщения ещё нет) не кешируем: дописывание в хвост
    // поколение не двигает, и единица из будущего протухнуть не сможет.
    if idx >= buf.messages.len() {
        return h;
    }
    let mut cache = app.height_cache.borrow_mut();
    // Заслон от разрастания: каждое новое поколение (резиз, вставка в
    // середину) оставляет старые ключи мусором, а чистить их некому.
    if cache.len() >= 65_536 {
        cache.clear();
    }
    cache.insert(key, h.min(u16::MAX as usize) as u16);
    h
}

/// Высота строки без кэша: разбор markdown и полный перенос. Эталон, с
/// которым сверяется кэш, и путь для режима поиска.
pub(crate) fn chat_row_height_uncached(app: &App, idx: usize, text_width: usize) -> usize {
    let theme = &app.theme;
    let lines = match (
        app.buffers.active().messages.get(idx),
        app.search_result_items.get(&app.buffers.active),
    ) {
        (Some(msg), Some(items)) => search_display_lines(msg, items, theme),
        (Some(msg), None) => make_message_line(msg, theme.chat_other, theme),
        (None, _) => return 1,
    };
    crate::wrap::wrapped_height(&lines, text_width).max(1)
}

/// Для каждого сообщения из `start..end` — номер буферной строки и сколько
/// строк экрана оно займёт после переноса. Высоты спрашивает `height_of`
/// ([`chat_row_height`]), чтобы окно мерилось теми же строками, что рисуются.
fn message_rows(
    buf: &Buffer,
    start: usize,
    end: usize,
    height_of: &dyn Fn(usize) -> usize,
) -> Vec<(usize, usize)> {
    let end = end.min(buf.messages.len());
    (start.min(end)..end).map(|i| (i, height_of(i))).collect()
}

/// Как окно чата `start..end` умещается на экран высотой `height`.
struct ChatViewport {
    /// Номер буферной строки, с которой начинается показ.
    first: usize,
    /// Строки, отрезанные у этого сообщения сверху.
    offset: usize,
    /// Геометрия всех сообщений окна — её же спрашивает мышь.
    rows: Vec<(usize, usize)>,
}

/// Показываются `height` строк экрана, заканчивающихся на `cut` строк выше
/// нижнего края окна: самые свежие (нижние) сообщения целые, обрезано сверху
/// оказывается только то, что не влезло, — пустых строк снизу не остаётся.
/// Отрезанные сверху строки отдаются `Paragraph::scroll((offset, 0))`, иначе
/// они не отрисовались бы вовсе.
///
/// Прежний порядок (сбрасывать целые сообщения с начала, пока сумма строк не
/// станет меньше экрана) на таком не срабатывал: сообщение выше экрана не
/// сбрасывается никогда, и `Paragraph` молча резал уже конец окна.
///
/// `cut` — строки, отсечённые снизу (`Buffer::cut`); ради них окно расширяется
/// назад до `height + cut` строк, иначе после отсечки показывать было бы нечего
/// и шаг прокрутки стоял бы на месте.
fn chat_viewport(
    buf: &Buffer,
    start: usize,
    end: usize,
    height: usize,
    cut: usize,
    height_of: &dyn Fn(usize) -> usize,
) -> ChatViewport {
    let mut rows = message_rows(buf, start, end, height_of);
    let mut total: usize = rows.iter().map(|(_, r)| r).sum();
    let mut first = start;
    // Окно `visible_window` отмерено строками буфера, а панели нужны строки
    // экрана: одно сообщение вполне бывает выше всего экрана. Добираем назад до
    // `height + cut` строк — ровно столько нужно, чтобы заполнить панель после
    // отсечки снизу.
    while total < height + cut && first > 0 {
        first -= 1;
        let r = height_of(first);
        rows.insert(0, (first, r));
        total += r;
    }
    // Показываем последние `height` строк окна без отсечённых снизу: самое
    // свежее сообщение всегда хотя бы начатой строкой да видно, а недостающее
    // отсекается у самого старого из показанных.
    let top = total.saturating_sub(cut.min(total)).saturating_sub(height);
    // Разложение верхней границы показа по сообщениям: что показывать первым и
    // сколько его строк отрезано.
    let mut acc = 0usize;
    let mut idx = rows.len();
    for (i, (_, r)) in rows.iter().enumerate() {
        if acc + r > top {
            idx = i;
            break;
        }
        acc += r;
    }
    let offset = top.saturating_sub(acc);
    ChatViewport {
        first: rows.get(idx).map_or(start, |(i, _)| *i),
        offset,
        rows,
    }
}

/// Разобрать сообщение в стилизованные строки (Line) для рендера в чате: время,
/// текст (свой или собеседника) и URL своим стилем. Поддерживает Markdown
/// (bold, italic, code, ссылки, URL) и fenced code blocks.
///
/// Без цвета здесь оставался только `Span::raw`, у которого цвета нет по
/// определению, — то есть чат печатался цветом терминала и палитра `/theme` до
/// текста переписки не доходила.
pub fn make_message_line(msg: &str, body_color: Color, theme: &Theme) -> Vec<Line<'static>> {
    let url_style = theme.url_style();
    let (time, body) = split_timestamp(msg);
    let body_style = Style::default().fg(body_color);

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
            spans.push(Span::styled(CONTINUATION_INDENT.to_string(), body_style));
        }

        let code_style = Style::default()
            .fg(theme.chat_url)
            .add_modifier(Modifier::DIM);

        // Обработка fenced code blocks (```)
        let trimmed = segment.trim();
        let is_opening_fence = trimmed.starts_with("```");
        let is_closing_fence = in_code_block && is_opening_fence;

        if is_opening_fence && !in_code_block {
            // Открывающий ``` — переключаем режим, рисуем маркер
            in_code_block = true;
            let lang = trimmed.strip_prefix("```").unwrap_or("").trim();
            let marker = if lang.is_empty() {
                "```".to_string()
            } else {
                format!("```{lang}")
            };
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
    let ts = format_ts_config(item.timestamp, true, "datetime");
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

/// Вести ли тело как комнатное сообщение `type='groupchat'` (XEP-0045 §7.4).
///
/// Комната — это буфер `BufferKind::Muc` по адресу получателя: его заводит
/// `/join`, а приехавшие groupchat-станция и presence участника только
/// повышают до него чужой буфер. Адрес с ресурсом комнатой быть не может:
/// `room@conf/nick` — личное сообщение участнику (§7.5), и `groupchat` на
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
/// комнаты (XEP-0045 §7.5, `room@conf/nick`) живёт под полным JID: срез до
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

/// Экранные колонки строки: эмодзи и восточные иероглифы занимают две клетки,
/// управляющие символы — ни одной. Считать заголовок по символам нельзя:
/// 🎭 стоит три байта, одну или две клетки в зависимости от терминала, и
/// «влезает по символам» означало бы «обрезан рамкой».
fn title_cols(s: &str) -> usize {
    s.chars()
        .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

/// Обрезать строку по экранным колонкам, оставив на конце `..` — тот же знак,
/// что у [`truncate_chars`], чтобы две обрезки одного заголовка выглядели
/// одинаково.
fn truncate_cols(s: &str, cols: usize) -> String {
    if title_cols(s) <= cols {
        return s.to_string();
    }
    if cols <= 2 {
        return ".".repeat(cols);
    }
    let budget = cols - 2;
    let mut out = String::new();
    let mut used = 0usize;
    for c in s.chars() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > budget {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push_str("..");
    out
}

/// Разделитель частей сводки. Одна константа на сборку строки и на подсчёт
/// колонок: разъехаться им — значит обрезать то, что по расчёту влезало.
const CONTEXT_SEP: &str = " · ";

/// Разделитель между фиксированной частью заголовка и сводкой.
const TITLE_SEP: &str = " │ ";

/// Правая половина заголовка рамки: сколько экранных колонок остаётся сводке
/// после фиксированной части [`chat_title`] и счётчика поиска. Считается отсюда
/// одним местом — сводка ужимается по тому же остатку, которым её потом режет
/// [`fit_chat_title`], и не бывает «влезает по бюджету, обрезано по факту».
pub fn context_room(fixed: &str, search: &str, cols: u16) -> usize {
    (cols as usize)
        .saturating_sub(title_cols(fixed) + title_cols(&title_search_part(search)))
        .saturating_sub(title_cols(TITLE_SEP))
}

/// Хвост заголовка со счётчиком поиска (`  |  🔍 3/12`).
fn title_search_part(search: &str) -> String {
    if search.is_empty() {
        String::new()
    } else {
        format!("  |  {search}")
    }
}

/// Добавляет часть сводки, если она целиком влезает в остаток колонок. Возвращает
/// `false` и ничего не меняет, когда не влезла: сводка обрывается на границе
/// части, а не посередине `do not disturb`.
fn push_part(parts: &mut Vec<String>, used: &mut usize, cols: usize, piece: String) -> bool {
    let sep_cols = if parts.is_empty() { 0 } else { title_cols(CONTEXT_SEP) };
    let need = *used + title_cols(&piece) + sep_cols;
    if need > cols {
        return false;
    }
    *used = need;
    parts.push(piece);
    true
}

/// Динамическая сводка об открытом разговоре — правая половина заголовка
/// рамки чата: как доступен собеседник, что он написал о себе, его настроение
/// и сколько у него живых девайсов; для комнаты — состав и тема.
///
/// Доступность рисуется всегда, включая `available` — в отличие от списка
/// участников комнаты (см. [`occupant_show_icon`]), где значок у каждого
/// доступного превратил бы список в ёлку. Здесь строка одна и про одного
/// человека, а молчание выворачивало смысл наизнанку: о контакте, которого
/// никогда не видели, ростер знает хотя бы `–`, а живой и доступный не
/// показывал в заголовке ничего, и пустая строка читалась как «оффлайн».
/// Доступность называется словом вслед за значком (`◐ extended away`): `◐` от
/// `○` отличает тот, кто эти глифы рисовал, а слово берётся то же, что печатает
/// `/whois` — рамка чата и досье не вправе называть одно состояние по-разному.
/// Пустая строка означает «сказать нечего»: до первого presence выдумывать
/// значок хуже, чем молчать.
///
/// `cols` — остаток колонок от [`context_room`]. Части расставляются по цене
/// для человека, и каждая добавляется, только пока влезает целиком: сводка
/// теряет часть целиком, а не `do not dis..`.
///
/// Уступок два, и оба иерархичны. Слово доступности выпадает первым:
/// развёрнутая сводка, из которой что-то вытеснено, пересобирается со значком
/// вместо слова, и остаётся та, где больше частей уместилось ЦЕЛИКОМ (при
/// равенстве — вообще уместилось). Сообщение человека уступает только обрезкой:
/// не влезло целиком — доезжает укороченным внутри кавычек
/// (`«не трогать: идёт ре..»`), и лишь когда на него не осталось
/// `MIN_STATUS_COLS` (четырёх) колонок — исчезает. `do not disturb` стоит
/// четырнадцать колонок, а сообщение человека — ровно столько, сколько человек
/// написал; когда обоим не хватает места, проигрывать должно слово, а
/// молчаливое исчезновение сообщения — та самая жалоба «статусное сообщение не
/// показывается»: прежняя слепая обрезка с правого края теряла его ровно тогда,
/// когда человек написал его первым, и заголовок выглядел пустым при полностью
/// исправной станции.
pub fn chat_context_line(ctx: &ChatContext, cols: usize) -> String {
    let (wordy, w_whole, w_kept) = context_parts(ctx, cols, true);
    let (compact, c_whole, c_kept) = context_parts(ctx, cols, false);
    if (c_whole, c_kept) > (w_whole, w_kept) {
        compact.join(CONTEXT_SEP)
    } else {
        wordy.join(CONTEXT_SEP)
    }
}

/// Меньше четырёх колонок на сообщение не тратимся: `«.»` ничего человеку не
/// скажет, а место в сводке займёт.
const MIN_STATUS_COLS: usize = 4;

/// Части сводки, втиснутые в `cols`, и два счётчика для выбора версии строки:
/// сколько частей уместилось ЦЕЛИКОМ и сколько вообще попало в строку (обрезанная
/// удержана, но не цела). `wordy` — называть ли доступность словом
/// (`⛔ do not disturb`) или значком (`⛔`).
fn context_parts(ctx: &ChatContext, cols: usize, wordy: bool) -> (Vec<String>, usize, usize) {
    let mut parts: Vec<String> = Vec::new();
    let mut used = 0;
    let mut whole = 0usize;
    macro_rules! part {
        ($piece:expr) => {
            if push_part(&mut parts, &mut used, cols, $piece) {
                whole += 1;
            }
        };
    }
    if let Some(n) = ctx.occupants {
        part!(format!("👥 {n}"));
    }
    if let Some(topic) = &ctx.topic {
        part!(format!("«{topic}»"));
    }
    if let Some(p) = ctx.presence {
        let icon = presence_icon(p).trim_end();
        part!(if wordy {
            format!("{icon} {}", presence_word(p))
        } else {
            icon.to_string()
        });
    }
    if let Some(status) = &ctx.status {
        // Сообщение человека — самая дорогая часть сводки: оно дороже слова
        // доступности, настроения и счётчика девайсов вместе. Прежняя политика
        // «целиком или ничего» съедала его целиком на восьмидесяти колонках при
        // статусе длиннее тридцати знаков — ровно то «сообщение статуса не
        // показывается», из-за которого вся эта механика и появилась. Теперь оно
        // доезжает обрезанным: половину фразы прочитать можно, ничего — нет.
        let piece = format!("«{status}»");
        if push_part(&mut parts, &mut used, cols, piece) {
            whole += 1;
        } else {
            let sep = if parts.is_empty() { 0 } else { title_cols(CONTEXT_SEP) };
            let left = cols.saturating_sub(used + sep);
            if left >= MIN_STATUS_COLS {
                parts.push(format!("«{}»", truncate_cols(status, left - 2)));
                used = cols;
            }
        }
    }
    if let Some(mood) = &ctx.mood {
        part!(format!("🎭{mood}"));
    }
    // Один девайс — норма, а не сведение: «2 devices» интересно, «1 device»
    // только шумит. Полное перечисление с доступностью каждого печатает /whois.
    if ctx.devices > 1 {
        part!(format!("{} devices", ctx.devices));
    }
    let kept = parts.len();
    (parts, whole, kept)
}

/// Собрать заголовок рамки: фиксированная часть [`chat_title`], динамическая
/// сводка и счётчик поиска — ужатые в `cols` колонок (`chat_inner.width`).
///
/// Обрезается всегда сводка и всегда с конца: `↑N ↓M` и `🔍 3/12` — то, по чему
/// читают, а тема комнаты украшение, которое узнаётся и по первым словам. Если
/// на сводку не осталось даже разделителя, она исчезает целиком — висящая
/// посреди заголовка палочка без содержимого выглядит сломанной.
///
/// Обрезка здесь — страховка: сводку строят по [`context_room`] с теми же
/// аргументами, и в норме она приходит уже по размеру.
pub fn fit_chat_title(fixed: &str, info: &str, search: &str, cols: u16) -> String {
    let search_part = title_search_part(search);
    if info.is_empty() {
        return format!("{fixed}{search_part}");
    }
    let room = context_room(fixed, search, cols);
    if room < 3 {
        return format!("{fixed}{search_part}");
    }
    format!("{fixed}{TITLE_SEP}{}{search_part}", truncate_cols(info, room))
}

/// Заголовок ростера: имя группы и счётчик «в сети / всего».
///
/// «В сети» — любой живой статус, то есть всё кроме `Offline`: `away`/`xa`/`dnd`
/// — человек за клавиатурой, а не отсутствующий, и свести его к нулю значит
/// врать о том, кто сейчас ответит. «Всего» — все контакты группы, включая тех,
/// кого свернутый заголовок прячет, чтобы по (2/9) было видно, сколько народа за
/// ним сидит.
///
/// Секция без группы называется «General»: такой группы в ростере нет, а пустой
/// заголовок выглядел бы сломанным.
pub fn roster_header_line(name: &str, online: usize, total: usize, collapsed: bool) -> String {
    let marker = if collapsed { '▸' } else { '≡' };
    let name = if name.is_empty() { "General" } else { name };
    format!(" {marker} {name} ({online}/{total})")
}

/// Ключ секции, куда попадают контакты без групп. Пустая строка выбрана не
/// случайно: она уже сортируется первой в порядок ростера, то есть «General» —
/// это заголовок по умолчанию, а не группа, которой у кого-то может найтись
/// место в списке.
pub const ROSTER_NO_GROUP: &str = "";

/// Группа, в которую контакт попадает на рендере: первая из перечисленных в
/// ростере, а если их нет — секция без группы. Единственное место, где это
/// правило решается: навигация обязана звать его, а не пересказывать.
pub fn roster_group_of(entry: &RosterEntry) -> String {
    entry
        .groups
        .first()
        .cloned()
        .unwrap_or_else(|| ROSTER_NO_GROUP.to_string())
}

/// Строка ростера под своим индексом — то, что видят навигация и клавиши.
#[derive(Debug, PartialEq, Eq)]
pub enum RosterRow {
    /// Заголовок группы ([`ROSTER_NO_GROUP`] — секция без группы).
    Header(String),
    /// Контакт (ключ `app.roster`, а не то, что нарисовано).
    Contact(String),
}

/// Чем занята каждая рисуемая строка ростера — в том же порядке, что отдаёт
/// [`build_grouped_roster`], и из тех же секций: индекс строки не то место, где
/// рендеру и поведению позволено расходиться.
pub fn roster_rows(app: &App) -> Vec<RosterRow> {
    let sections = roster_sections(app);
    let mut rows = Vec::with_capacity(sections.iter().map(|s| s.entries.len() + 1).sum());
    for s in &sections {
        rows.push(RosterRow::Header(s.key.clone()));
        if !s.collapsed {
            rows.extend(s.entries.iter().map(|(_, key)| RosterRow::Contact(key.clone())));
        }
    }
    rows
}

/// Секция ростера: одна группа со всем, что о ней нужно знать рендеру.
struct RosterSection<'a> {
    /// Имя группы либо [`ROSTER_NO_GROUP`] для контактов без групп.
    key: String,
    /// Контакты секции в порядке рисования: запись и ключ `app.roster`.
    entries: Vec<(&'a RosterEntry, String)>,
    /// Сколько контактов в секции вообще, включая скрытые фильтром —
    /// знаменатель счётчика, чтобы (2/9) говорило, сколько народа не видно.
    everyone: usize,
    online: usize,
    collapsed: bool,
}

/// Все контакты ростера в порядке рисования: сначала секция без группы (её ключ
/// — пустая строка, и она сортируется первой), затем группы по алфавиту; внутри
/// секции — по JID.
fn roster_ordered_entries(app: &App) -> Vec<(&RosterEntry, String)> {
    let mut v: Vec<(&RosterEntry, String)> = app
        .roster
        .iter()
        .map(|(key, entry)| (entry, key.clone()))
        .collect();
    v.sort_by(|(a, _), (b, _)| {
        roster_group_of(a)
            .cmp(&roster_group_of(b))
            .then_with(|| a.jid.cmp(&b.jid))
    });
    v
}

/// Разложить ростер по секциям — единственное место, где ростер режется на
/// группы. Отсюда идут и рендер, и навигация, и каретка: свёрнутая группа не
/// может «забыть» свернуться для клавиш, а заголовок — разойтись со списком.
fn roster_sections(app: &App) -> Vec<RosterSection<'_>> {
    let mut order: Vec<String> = Vec::new();
    let mut sections: std::collections::BTreeMap<String, Vec<(&RosterEntry, String)>> =
        std::collections::BTreeMap::new();
    for (entry, key) in roster_ordered_entries(app) {
        let group = roster_group_of(entry);
        if !sections.contains_key(&group) {
            order.push(group.clone());
        }
        sections.entry(group).or_default().push((entry, key));
    }

    let mut out = Vec::with_capacity(order.len());
    for key in order {
        let Some(members) = sections.remove(&key) else {
            continue;
        };
        let online = members
            .iter()
            .filter(|(e, _)| e.presence != RosterPresence::Offline)
            .count();
        let everyone = members.len();
        let entries: Vec<(&RosterEntry, String)> = if app.roster_hide_offline {
            members
                .into_iter()
                .filter(|(e, _)| e.presence != RosterPresence::Offline)
                .collect()
        } else {
            members
        };
        // Секция, где некого показать, не показывает и заголовок: нуль над
        // пустотой — это дыра, в которую проваливается каретка.
        if entries.is_empty() {
            continue;
        }
        let collapsed = app.roster_collapsed.contains(key.as_str());
        out.push(RosterSection {
            key,
            entries,
            everyone,
            online,
            collapsed,
        });
    }
    out
}

/// Построить сгруппированный по группам список для рендера ростера.
/// Построить сгруппированный по группам список виджетов ростера.
///
/// Каждый элемент — либо заголовок группы (стиль `roster_group_header`), либо
/// контакт (стиль `roster_item`/`roster_highlight`). Контакты без групп
/// попадают в секцию «≡ General» в начале. Если у контакта несколько групп —
/// он отображается в первой (по алфавиту).
///
/// Возвращает (виджеты, ключи): второй вектор — нормализованный JID для каждого
/// элемента (`None` — заголовок группы, `Some(key)` — контакт). Ключом можно
/// достать запись из `app.roster`.
/// Отпечаток ростерного состояния рисования: всё, от чего зависит вывод
/// `build_grouped_roster`. Пересчитывается на каждый вызов — O(ростер),
/// но без аллокаций, и на хэшировании строк это на порядок дешевле
/// постройки виджетов.
pub(crate) fn roster_fingerprint(app: &App) -> u64 {
    // FNV-1a: стабильность стандартного хэшера между релизами не
    // гарантирована, а здесь нужно лишь сравнение значений внутри одного
    // процесса.
    fn feed(h: u64, bytes: &[u8]) -> u64 {
        let mut h = h;
        for &b in bytes {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }
    fn field(h: u64, s: &str) -> u64 {
        feed(feed(h, s.as_bytes()), b"\xff")
    }
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    h = field(h, app.theme.name.as_str());
    h = feed(h, &[app.roster_hide_offline as u8]);
    match &app.current_target {
        Some(t) => h = field(h, t),
        None => h = feed(h, b"\x00"),
    }
    for key in &app.roster_collapsed {
        h = field(h, key);
    }
    h = feed(h, b"\x1e");
    for (jid, mood) in &app.contact_moods {
        h = field(h, jid);
        // Только имя: строка ростера показывает `🎭happy` без подписи, значит
        // смена одной подписи перерисовывать список не заставляет.
        h = field(h, &mood.name);
    }
    h = feed(h, b"\x1e");
    for (key, entry) in &app.roster {
        h = field(h, key);
        h = field(h, &entry.jid);
        h = field(h, &entry.display);
        match &entry.roster_name {
            Some(n) => h = field(h, n),
            None => h = feed(h, b"\x00"),
        }
        for group in &entry.groups {
            h = field(h, group);
        }
        h = feed(h, &[entry.presence as u8]);
    }
    h
}

pub fn build_grouped_roster(app: &App) -> (Vec<ListItem<'static>>, Vec<Option<String>>) {
    with_grouped_roster(app, |items, keys| (items.to_vec(), keys.to_vec()))
}

/// Тот же ростер, но без копирования всего списка: `f` видит срезы внутри
/// кэша. Рендеру нужно именно это — из списка берётся только видимое окно.
pub(crate) fn with_grouped_roster<R>(
    app: &App,
    f: impl FnOnce(&[ListItem<'static>], &[Option<String>]) -> R,
) -> R {
    let fingerprint = roster_fingerprint(app);
    let mut cache = app.roster_cache.borrow_mut();
    if !cache.as_ref().is_some_and(|c| c.fingerprint == fingerprint) {
        let (items, keys) = build_grouped_roster_uncached(app);
        *cache = Some(crate::app::RosterCache { fingerprint, items, keys });
    }
    let cache = cache.as_ref().expect("ветка выше гарантировала Some");
    f(&cache.items, &cache.keys)
}

pub(crate) fn build_grouped_roster_uncached(app: &App) -> (Vec<ListItem<'static>>, Vec<Option<String>>) {
    let mut items: Vec<ListItem<'static>> = Vec::new();
    let mut roster_idx: Vec<Option<String>> = Vec::new();

    for section in roster_sections(app) {
        items.push(
            ListItem::new(roster_header_line(
                &section.key,
                section.online,
                section.everyone,
                section.collapsed,
            ))
            .style(Style::default().fg(app.theme.roster_group_header)),
        );
        roster_idx.push(None); // заголовок — не контакт
        if section.collapsed {
            continue;
        }
        for (entry, key) in section.entries {
            items.push(make_roster_contact_line(entry, app));
            roster_idx.push(Some(key));
        }
    }

    (items, roster_idx)
}

/// Одна строка контакта в ростере: иконка + имя/ник + настроение + стиль.
pub fn make_roster_contact_line(entry: &RosterEntry, app: &App) -> ListItem<'static> {
    let mood_suffix = app
        .contact_moods
        .get(&entry.jid)
        .map(|m| format!(" 🎭{}", m.name))
        .unwrap_or_default();
    let mut style = Style::default().fg(app.theme.roster_item);
    if entry.presence == RosterPresence::Offline {
        style = style.add_modifier(Modifier::DIM);
    }
    if app.current_target.as_deref() == Some(entry.jid.as_str()) {
        style = style
            .fg(app.theme.roster_highlight)
            .add_modifier(Modifier::BOLD);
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

    // --- Правая панель: ростер или участники комнаты ---
    let is_muc = app.buffers.active().kind == BufferKind::Muc;

    if is_muc {
        // ── Список участников комнаты ──
        let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
        let occupants = app.room_occupants.get(room_jid);
        let occ_list: Vec<&Occupant> = occupants.map(|v| v.as_slice()).unwrap_or(&[]).iter().collect();
        let occ_total = occ_list.len();
        app.occupants_visible_height.set(roster_height);

        let occ_from = app.occupants_offset.min(occ_total.saturating_sub(1));
        let occ_to = (occ_from + roster_height).min(occ_total);
        let occ_below = occ_total.saturating_sub(occ_to);

        let occ_title = match (app.occupants_offset, occ_below) {
            (0, 0) => format!(" Participants ({occ_total}) "),
            (u, 0) => format!(" Participants ↑{u} ({occ_total}) "),
            (0, d) => format!(" Participants ↓{d} ({occ_total}) "),
            (u, d) => format!(" Participants ↑{u} ↓{d} ({occ_total}) "),
        };
        let occ_block = Block::default()
            .borders(Borders::ALL)
            .title(occ_title)
            .border_style(Style::default().fg(app.theme.roster_border))
            .title_style(Style::default().fg(app.theme.roster_title));

        let occ_highlight = if app.focus == FocusTarget::Occupants {
            Style::default()
                .fg(app.theme.roster_highlight)
                .add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(app.theme.roster_highlight)
        };

        let occ_items: Vec<ListItem> = occ_list[occ_from..occ_to]
            .iter()
            .map(|o| {
                let role_badge = o.role.as_deref().map(|r| match r {
                    "moderator" => "+",
                    "participant" => "",
                    "visitor" => "-",
                    _ => "?",
                }).unwrap_or("");
                let affiliation_badge = o.affiliation.as_deref().map(|a| match a {
                    "owner" => " @owner",
                    "admin" => " @admin",
                    "member" => "",
                    "outcast" => " ⛔",
                    _ => "",
                }).unwrap_or("");
                let show_badge = occupant_show_icon(o.show.as_deref());
                let label = format!(
                    " {}{}{}{} ",
                    o.nick, role_badge, affiliation_badge, show_badge
                );
                ListItem::new(label).style(Style::default().fg(app.theme.roster_item))
            })
            .collect();

        let occ_list_widget = List::new(occ_items)
            .block(occ_block)
            .highlight_style(occ_highlight)
            .highlight_symbol("▸ ");

        frame.render_widget(Clear, screen.roster);
        let occ_rel = if app.focus == FocusTarget::Occupants
            && app.occupants_selected >= occ_from
            && app.occupants_selected < occ_to
        {
            Some(app.occupants_selected - occ_from)
        } else {
            None
        };
        let mut occ_state = ListState::default();
        occ_state.select(occ_rel);
        frame.render_stateful_widget(occ_list_widget, screen.roster, &mut occ_state);
    } else {
        // ── Ростер ──
        // Окно берётся из кэша списком наружу не копируя: перестройка —
        // только когда изменился отпечаток состояния.
        let (roster_from, roster_to, roster_below, roster_items) =
            with_grouped_roster(app, |items, _| {
                let total = items.len();
                let from = app.roster_offset.min(total.saturating_sub(1));
                let to = (from + roster_height).min(total);
                (
                    from,
                    to,
                    total.saturating_sub(to),
                    items[from..to].to_vec(),
                )
            });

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
            Style::default()
                .fg(app.theme.roster_highlight)
                .add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(app.theme.roster_highlight)
        };
        let roster = List::new(roster_items)
            .block(roster_block)
            .highlight_style(roster_highlight)
            .highlight_symbol("▸ ");
        frame.render_widget(Clear, screen.roster);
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
    }

    // --- Чат (используем активный буфер) ---
    // Clear перед рендером: при смене буфера старый контент может быть длиннее
    // нового, и без очистки снизу остаются мусорные символы.
    frame.render_widget(Clear, screen.chat);

    let messages = &app.buffers.active().messages;
    let scroll = app.buffers.active().scroll;
    let (chat_start, chat_end) = app.buffers.active().visible_window(chat_height);
    // chat_start может быть скорректирован ниже по перенесённым строкам
    // (см. `chat_viewport`).
    let mut chat_start = chat_start;
    // Индикатор относится к открытому разговору, поэтому спрашивается адресом
    // его буфера. У комнаты он горит, когда печатает любой участник: станция
    // приезжает под ником (`room@conf/nick`), а сопоставляется по голому JID.
    let typing = app
        .buffers
        .active()
        .jid
        .as_deref()
        .is_some_and(|jid| app.is_typing(jid, Instant::now()));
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

    // Ширина переноса одна на оба ответвления (обычный чат и результаты
    // поиска) и равна ей же, чем считает прокрутку `chat_viewport`: две
    // ширины — это две разные геометрии окна и отрезанные строки.
    let text_width = chat_text_width(screen.chat_inner.width) as usize;
    let mut chat_lines: Vec<Line<'static>> = Vec::with_capacity(chat_end - chat_start);

    // Окно пересчитывается на строки экрана один раз на обе ветки. Search-буфер
    // брал `visible_window` как есть, то есть `height` строк буфера, а
    // перенесённых строк в них было вдвое больше: параграф резал низ, и нижняя
    // половина выдачи — самые свежие совпадения — не рисовалась вовсе.
    let win_start = chat_start;
    let height_of = |idx: usize| chat_row_height(app, idx, text_width);
    let vp = chat_viewport(
        app.buffers.active(),
        chat_start,
        chat_end,
        chat_height,
        app.buffers.active().cut,
        &height_of,
    );
    chat_start = vp.first;
    // Строки, отрезанные у первого показанного сообщения: `Paragraph`
    // сдвигается на них, иначе хвост сообщения выше экрана недостижим.
    let chat_scroll = vp.offset;
    if vp.offset > 0 {
        tracing::trace!(
            "chat: верх окна срезан на {} строк ({} -> {})",
            vp.offset,
            win_start,
            vp.first
        );
    }
    let shown_rows = &vp.rows[vp.rows.partition_point(|(i, _)| *i < vp.first)..];

    let active_idx = app.buffers.active;
    if let Some(items) = app.search_result_items.get(&active_idx) {
        // Search-буфер: стиль строки выбирается по её префиксу — ── заголовок
        // группы, ┊ контекст, →/← совпадение.
        for &(abs, _) in shown_rows {
            chat_lines.extend(search_display_lines(
                &messages[abs],
                items,
                &app.theme,
            ));
        }
    } else {
        // Обычный буфер (и search-буфер без структурированных данных).
        // Строки считаются тем же переносом, каким рисуются (`wrap_lines`), и
        // по ним же решается, с какого сообщения начинается показ, сколько его
        // строк отрезано сверху (`chat_scroll`) и сколько снизу (`cut`) — иначе
        // сообщение длиннее экрана недостижимо, а шаг прокрутки листает целое
        // сообщение вместо строки терминала.
        for &(abs, _) in shown_rows {
            let msg = &messages[abs];
            // Цвет тела сообщения — по отправителю.
            let sender = parse_sender(msg);
            let body_color = if sender == "me" || sender.is_empty() {
                app.theme.chat_self
            } else {
                app.theme.sender_color(sender)
            };
            let lines = make_message_line(msg, body_color, &app.theme);
            if app.search_active && app.search_matches.contains(&abs) {
                let hl = app.theme.chat_search_highlight();
                chat_lines.extend(lines.into_iter().map(|mut l| {
                    l.style = hl;
                    l
                }));
            } else if app.copy_mode && app.copy_cursor == Some(abs) && app.copy_selection.contains(&abs) {
                // И курсор, и выделение — reversed + bold, чтобы было видно оба
                let hl = Style::default()
                    .fg(app.theme.chat_other)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD);
                chat_lines.extend(lines.into_iter().map(|mut l| {
                    l.style = hl;
                    l
                }));
            } else if app.copy_mode && app.copy_selection.contains(&abs) {
                let hl = Style::default()
                    .fg(app.theme.chat_other)
                    .add_modifier(Modifier::REVERSED);
                chat_lines.extend(lines.into_iter().map(|mut l| {
                    l.style = hl;
                    l
                }));
            } else if app.copy_mode && app.copy_cursor == Some(abs) {
                // Курсор copy mode — подложка, отличная от выделения
                let hl = Style::default()
                    .bg(app.theme.chat_other)
                    .add_modifier(Modifier::DIM);
                chat_lines.extend(lines.into_iter().map(|mut l| {
                    l.style = hl;
                    l
                }));
            } else {
                chat_lines.extend(lines);
            }
        }
    }
    // После `chat_viewport` chat_start мог измениться.
    // Пересчитываем заголовок, чтобы ↑N показывал правильное число.
    // `chat_above` — строки ленты выше видимого окна.
    let chat_above = chat_start;
    let chat_header = chat_title(app.connected, chat_above, scroll, typing);
    // Сводка собеседника/комнаты дописывается в тот же заголовок: отдельная
    // строка съела бы клетку у ленты, а статус-буфер для этого слишком далеко
    // от глаз. Берётся активный буфер, а не `current_target`: показывать надо
    // то, что человек сейчас читает, а не то, куда уйдёт сообщение.
    let chat_info = chat_context_line(
        &app.chat_context(active_idx),
        context_room(&chat_header, &search_info, screen.chat_inner.width),
    );
    let chat_block_title =
        fit_chat_title(&chat_header, &chat_info, &search_info, screen.chat_inner.width);
    let chat_block = Block::default()
        .borders(Borders::ALL)
        .title(chat_block_title)
        .border_style(Style::default().fg(app.theme.chat_border))
        .title_style(Style::default().fg(app.theme.chat_title));
    // Рамка — отдельно от текста: в неё упирается перенос, а `wrap_lines`
    // держит каждую строку не шире текстовой области, поэтому последний
    // символ сообщения не рисуется поверх рамки.
    frame.render_widget(chat_block, screen.chat);
    let chat_text = Rect {
        width: chat_text_width(screen.chat_inner.width),
        ..screen.chat_inner
    };
    // Строки уже перенесены в `text_width` тем же переносом, которым считалась
    // прокрутка. Второй перенос (`Wrap` у `Paragraph`) отсчитывал бы строки не
    // того переноса, а `chat_scroll` показал бы не то место истории.
    let chat_lines: Vec<Line<'static>> = chat_lines
        .iter()
        .flat_map(|l| crate::wrap::wrap_lines(std::slice::from_ref(l), text_width))
        .collect();
    // Раскладчик наш, не `Paragraph`: он шагает клеткой на цену кластера в
    // сетке терминала (`wrap::term_advance`), а `Paragraph` идёт по
    // `unicode-width` — после кластера, за который терминал не заплатил,
    // правая часть строки стоит в буфере правее, чем в терминале, и хвост
    // строки диффом не пишется вовсе.
    frame.render_widget(
        crate::wrap::TermLines::new(chat_lines).scroll(chat_scroll as u16),
        chat_text,
    );

    // Принудительная эмиссия пустых ячеек: ratatui diff считает `Cell::EMPTY`
    // (symbol=None) и обычный пробел равными через `symbol()` -> `" "`.
    // Если во фрейме N на позиции был wide-символ (🔑/⚠ — OX префиксы), его
    // трейловая ячейка имеет symbol=None, а во фрейме N+1 после Clear —
    // тоже None. Diff пропускает такую ячейку, но терминал физически всё ещё
    // показывает правую половинку wide-символа — «мусор в воздухе».
    // CellDiffOption::AlwaysUpdate заставляет diff всегда эмитить ячейку,
    // независимо от равенства с предыдущим фреймом.
    // Клетки, которые сами объявили свою ширину (спорный кластер), не
    // трогаем: у diff-опции одно значение на клетку, и на место
    // ForcedWidth встанет шаг не той длины, что занял глиф.
    for y in screen.chat_inner.top()..screen.chat_inner.bottom() {
        for x in screen.chat_inner.left()..screen.chat_inner.right() {
            let cell = &mut frame.buffer_mut()[(x, y)];
            if cell.diff_option == CellDiffOption::None
                && cell.fg == Color::Reset
                && cell.bg == Color::Reset
                && cell.modifier == Modifier::empty()
            {
                cell.diff_option = CellDiffOption::AlwaysUpdate;
            }
        }
    }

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
                Style::default()
                    .fg(app.theme.input_text)
                    .add_modifier(Modifier::DIM),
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
    let sm_str = if app.sm_active { " 📡" } else { "" };
    let ox_str = if app.ox_active { " 🔑" } else { "" };
    let copy_str = if app.copy_mode {
        let total = app.buffers.active().messages.len();
        let cur_str = app.copy_cursor.map_or_else(|| "-".into(), |c| c.to_string());
        format!(
            " 📋COPY[{}] {}/{}",
            cur_str,
            app.copy_selection.len(),
            total,
        )
    } else {
        String::new()
    };
    // Соединение — один знак: зелёный ● / красный ○, без слова. Своё состояние
    // идёт СРАЗУ ЗА кружком и левее адреса: `Paragraph` обрывает строку с правого
    // края, и в старом порядке («jid → адресат, потом show») присутствие
    // исчезало первым — кружок был, а какой статус, прочитать нечем. Статусное
    // сообщение ограничено сверху: длинный текст похоронил бы адрес целиком.
    let status_conn = format!(" {} ", if app.connected { "●" } else { "○" });
    let show_str = match app.own_status_show.as_deref() {
        Some(s) if !s.is_empty() => s,
        _ => "online",
    };
    let own_str = match app.own_status_text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => format!("{show_str} «{}» ", truncate_chars(text, 32)),
        _ => format!("{show_str} "),
    };
    let status_rest = format!(
        "{}|  {}  {} {}{}{}{}",
        own_str,
        app.jid,
        app.current_target
            .as_ref()
            .map(|t| format!("→ {t}"))
            .unwrap_or_default(),
        sm_str,
        ox_str,
        copy_str,
        unread_str,
    );
    let status_conn_style = Style::default().fg(if app.connected {
        app.theme.status_connected
    } else {
        app.theme.status_disconnected
    });
    let status_line = Line::from(vec![
        Span::styled(status_conn, status_conn_style),
        Span::styled(status_rest, Style::default().fg(app.theme.status_fg)),
    ]);
    frame.render_widget(Paragraph::new(status_line), screen.status);

    // --- Контекстное меню (правый клик) ---
    if app.context_menu.visible {
        render_context_menu(frame, app);
    }

    // --- Popup завершения (fzf) ---
    if app.completion_popup.is_some() {
        render_completion_popup(frame, app);
    }
}
