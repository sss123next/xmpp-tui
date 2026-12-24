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

/// Направление жеста прокрутки. `Up` — «в историю»: колесо вверх, PageUp, ↑.
///
/// Знак живёт здесь, а не в конфиге: пара «`page_up = chat`,
/// `page_down = history`» означала бы, что один жест уводит в архив, а
/// противоположный подставляет черновик, — разъехаться такой настройке стоило
/// бы одного символа, а чинить её пришлось бы по описанию симптома.
///
/// Для ленты `Up` — это **плюс** к `scroll`: смещение отмеряется от нового
/// конца, тогда как `roster_offset` ростера отмеряется от начала, и один и тот
/// же жест в двух панелях обязан двигать содержимое в разные стороны (прежний
/// чат не инвертировал знак: колесо вниз опускало ленту в историю, поднимая
/// ростер).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDir {
    Up,
    Down,
}

/// Чем закончился жест: съеден или принадлежит полю ввода.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollOutcome {
    Done,
    /// Действие `caret` — клавишу надо отдать textarea, и делает это сам
    /// вызывающий: только у него есть `KeyEvent` и канал, нужный `on_typed`.
    PassToInput,
}

/// Делает то, что назначено на жест прокрутки (`ui.keys.*`).
///
/// `lines` — величина хода в **строках экрана**: страница несёт высоту панели,
/// колесо — `ui.mouse.scroll_lines`, стрелка — единицу. `screen` может
/// отсутствовать (нет живого терминала): действие над лентой тогда нечего
/// применять, а прогулка по истории ввода и смена вкладки от размера окна не
/// зависят.
pub fn run_scroll_action(
    app: &mut App,
    screen: Option<&Screen>,
    action: ScrollAction,
    dir: ScrollDir,
    lines: usize,
) -> ScrollOutcome {
    let up = dir == ScrollDir::Up;
    match action {
        ScrollAction::Chat => {
            let Some(screen) = screen else {
                return ScrollOutcome::Done;
            };
            let delta = if up { lines as isize } else { -(lines as isize) };
            scroll_chat(app, screen, delta);
            if up {
                app.try_auto_load_more(Some(screen.chat_inner.height as usize));
            }
            ScrollOutcome::Done
        }
        ScrollAction::History => {
            if up {
                app.history_previous();
            } else {
                app.history_next();
            }
            ScrollOutcome::Done
        }
        ScrollAction::Buffer => {
            switch_buffer(app, !up);
            ScrollOutcome::Done
        }
        ScrollAction::Caret => ScrollOutcome::PassToInput,
        ScrollAction::None => ScrollOutcome::Done,
    }
}

/// Переключение вкладки жестом прокрутки.
///
/// `current_target` едет за вкладкой обязательно: цель ответа живёт отдельно от
/// активного буфера, и жест, сменивший чат, но не сменивший цель, отправил бы
/// следующее сообщение в прежнюю комнату.
pub fn switch_buffer(app: &mut App, next: bool) {
    app.exit_search();
    if next {
        app.buffers.next(false);
    } else {
        app.buffers.prev(false);
    }
    app.current_target = app.buffers.active().jid.clone();
}

/// Хватает ли над панелью строк экрана, чтобы она осталась полной, когда окно
/// стоит на `(end, cut)`: ниже `end` панель показывает `cut`-й с конца строки,
/// выше — `height` строк. Ход считается идти некуда, как только история над
/// панелью кончается: иначе под самыми старыми сообщениями оставались пустые
/// строки, а `Home` показывал огрызок.
///
/// Обход — по строкам буфера назад от `end`, не больше `height + 1` шагов:
/// строка экрана длиннее строки буфера не бывает, а одно сообщение выше всего
/// экрана остановит цикл на первой же итерации.
fn pane_has_rows_above(
    app: &App,
    end: usize,
    cut: usize,
    height: usize,
    text_width: usize,
) -> bool {
    let mut acc = 0usize;
    let mut i = end;
    while acc < height + cut {
        if i == 0 {
            return false;
        }
        i -= 1;
        acc += crate::ui::chat_row_height(app, i, text_width);
    }
    true
}

/// Сдвиг окна чата на `lines` **строк экрана**: плюс — в историю, минус — к
/// новым сообщениям.
///
/// `scroll` отмеряется строками буфера, а панель показывает строки переноса,
/// поэтому шаг устроен так: сначала режется снизу текущей нижней строки окна
/// (`cut`), а когда она ушла целиком — окно сдвигается на сообщение (`scroll`)
/// и резка начинается заново. Прежний прямой ход `scroll ± 1` листал чат на
/// высоту одного сообщения — то есть на 1–4 строки терминала за щелчок колеса,
/// и прочитать перенесённое сообщение построчно было нельзя.
///
/// Ограничители с обеих сторон: ниже нового конца хода нет, выше — пока панель
/// остаётся полной (см. [`pane_has_rows_above`]). Без верхнего `PageUp` уводил
/// `scroll` за начало, окно съезжало в пустоту и чат рисовался чистым экраном.
///
/// Окно ставит [`Buffer::set_scroll_pos`], а не пишет в поля: счётчик
/// непрочитанного определён как «строки ниже окна», и окно, вернувшееся к
/// новому концу, не имеет права его носить.
pub fn scroll_chat(app: &mut App, screen: &Screen, lines: isize) {
    if lines == 0 {
        return;
    }
    let text_width = crate::ui::chat_text_width(screen.chat_inner.width) as usize;
    let height = screen.chat_inner.height as usize;
    let len = {
        let buf = app.buffers.active();
        if buf.messages.is_empty() {
            return;
        }
        buf.messages.len()
    };
    let rows_of = |idx: usize| crate::ui::chat_row_height(app, idx, text_width);
    let mut scroll = active_scroll(app);
    let mut cut = app.buffers.active().cut;
    // Мутации буфера (пришло сообщение, отрезали по `max_lines`) могли оставить
    // `cut` за пределами новой нижней строки окна.
    cut = cut.min(rows_of(len - scroll - 1).saturating_sub(1));

    let mut steps = lines.unsigned_abs();
    while steps > 0 {
        let end = len - scroll;
        if lines > 0 {
            let bottom = rows_of(end - 1);
            if cut + 1 < bottom && pane_has_rows_above(app, end, cut + 1, height, text_width) {
                cut += 1;
            } else if scroll + 1 < len
                && pane_has_rows_above(app, end - 1, 0, height, text_width)
            {
                scroll += 1;
                cut = 0;
            } else {
                break;
            }
        } else if cut > 0 {
            cut -= 1;
        } else if scroll > 0 {
            scroll -= 1;
            cut = rows_of(len - scroll - 1).saturating_sub(1);
        } else {
            break;
        }
        steps -= 1;
    }
    app.buffers.active_mut().set_scroll_pos(scroll, cut);
}

/// Прокрутка в самое начало истории так, чтобы панель была полна, а самое
/// старое сообщение стояло прижатым к её верхнему краю — и подгрузка
/// следующей страницы архива.
///
/// [`Buffer::scroll_to_top`] умеет отмерить только строки буфера, а панели
/// нужны строки экрана: на рваной истории окно, отмеренное «до первого
/// сообщения», показывало два его огрызка и пустоту до самого поля ввода.
///
/// Подгрузка живёт здесь, а не в ветке клавиши `Home`: «в начало» — тоже
/// движение вверх по ленте, и жест, у которого нет продолжения, упирается в
/// потолок буфера ровно так же, как в него упирался `PageUp`.
pub fn scroll_chat_top(app: &mut App, screen: &Screen) {
    pane_to_the_oldest_rows(app, screen);
    let height = screen.chat_inner.height as usize;
    app.try_auto_load_more(Some(height));
}

/// Поставить окно так, чтобы панель была полна от самой старой строки.
fn pane_to_the_oldest_rows(app: &mut App, screen: &Screen) {
    let text_width = crate::ui::chat_text_width(screen.chat_inner.width) as usize;
    let height = screen.chat_inner.height as usize;
    let len = {
        let buf = app.buffers.active();
        if buf.messages.is_empty() {
            return;
        }
        buf.messages.len()
    };
    // Строка, на которой история достигает высоты панели: её нижняя половина
    // и есть нижний край панели.
    let mut acc = 0usize;
    let mut last = 0usize;
    while last < len {
        acc += crate::ui::chat_row_height(app, last, text_width);
        if acc >= height {
            break;
        }
        last += 1;
    }
    if last >= len {
        // Вся история короче панели: показываем её целиком, якорь — верх.
        app.buffers.active_mut().set_scroll_pos(0, 0);
        return;
    }
    let cut = acc
        .saturating_sub(height)
        .min(crate::ui::chat_row_height(app, last, text_width).saturating_sub(1));
    app.buffers.active_mut().set_scroll_pos(len - last - 1, cut);
}
