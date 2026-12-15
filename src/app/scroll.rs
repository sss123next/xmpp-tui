//! Прокрутка и подгрузка истории чата.
//!
//! Содержит функции для скролла чата и определения видимой области.
//! App-методы для подгрузки истории (load_history_*) остаются в `mod.rs`.

use super::*;
use ratatui::Terminal;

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
    Some(screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    ))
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
