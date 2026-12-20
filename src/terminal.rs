//! Terminal capabilities detection и интеграция с продвинутыми протоколами.
//!
//! Probe при старте: kitty keyboard protocol, synchronized updates,
//! bracketed paste, focus events, truecolor, pixel dimensions.
//! Результаты кэшируются в `TerminalCapabilities` на сессию.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

/// Тип мультиплексора.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multiplexer {
    Tmux,
    Screen,
}

/// Глубина цвета терминала.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    TrueColor,
    Color256,
    Color16,
    Color8,
}

/// Возможности терминала, обнаруженные при старте.
#[derive(Debug, Clone)]
pub struct TerminalCapabilities {
    /// Kitty keyboard protocol (CSI-u) доступен
    pub kitty_keyboard: bool,
    /// Bracketed paste mode
    pub bracketed_paste: bool,
    /// Focus events (FocusGained/FocusLost)
    pub focus_events: bool,
    /// TrueColor (24-bit)
    pub true_color: bool,
    /// Глубина цвета после деградации
    pub color_depth: ColorDepth,
    /// Размер окна в пикселях (если доступен)
    pub pixel_dimensions: Option<(u16, u16)>,
    /// Synchronized updates (DEC-2026)
    pub synchronized_updates: bool,
    /// Захватывать ли мышь (`ui.mouse.enabled`). Без него `enable_all`
    /// включал mouse tracking всегда, и при `mouse.enabled = false` терминал
    /// терял колесо скролла и выделение, а приложение игнорировало каждое
    /// пришедшее мышиное событие.
    pub mouse_capture: bool,
    /// Обнаруженный мультиплексор
    pub multiplexer: Option<Multiplexer>,
}

impl Default for TerminalCapabilities {
    fn default() -> Self {
        Self {
            kitty_keyboard: false,
            bracketed_paste: false,
            focus_events: false,
            true_color: false,
            color_depth: ColorDepth::Color256,
            pixel_dimensions: None,
            synchronized_updates: false,
            mouse_capture: false,
            multiplexer: None,
        }
    }
}

impl TerminalCapabilities {
    /// Обнаружить возможности терминала. Вызывается один раз при старте TUI.
    ///
    /// Использует:
    /// - `$COLORTERM`, `$TERM`, `$NO_COLOR`, `$TMUX` для быстрых проверок
    /// - crossterm API для kitty keyboard, focus events, pixel size
    /// - Пробу ESC-последовательностей для synchronized updates
    pub fn detect() -> io::Result<Self> {
        let multiplexer = detect_multiplexer();
        let true_color = detect_true_color();
        let color_depth = resolve_color_depth(true_color);

        // Kitty keyboard: probe через crossterm::terminal
        let kitty_keyboard = crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);

        // Pixel dimensions
        let pixel_dimensions = crossterm::terminal::window_size()
            .ok()
            .map(|ws| (ws.width, ws.height));

        // Synchronized updates — по белому списку терминалов. Прежний пробник
        // писал в терминал `ESC[?2026h` и считал успехом то, что запись не
        // упала (то есть успехом для любого терминала), а парного `l` не
        // отправлял: паника между детектом и первым кадром оставляла экран в
        // режиме синхронного обновления — терминал перестаёт выводить вывод.
        let synchronized_updates = detect_synchronized_updates();

        Ok(Self {
            kitty_keyboard,
            bracketed_paste: true, // включается всегда; не поддерживающие игнорируют
            focus_events: true,    // всегда; не поддерживающие игнорируют
            true_color,
            color_depth,
            pixel_dimensions,
            synchronized_updates,
            // Захват мыши решает конфиг (`ui.mouse.enabled`), а не детект, —
            // это делает `run_tui` до `enable_all`.
            mouse_capture: false,
            multiplexer,
        })
    }

    /// Включить все продвинутые протоколы ввода.
    ///
    /// `out` — приёмник последовательностей: в бою `io::stdout()`, в тестах —
    /// буфер. Иначе «что именно мы включаем» невозможно проверить без
    /// настоящего терминала.
    pub fn enable_all(&self, out: &mut impl Write) -> io::Result<()> {
        // Mouse capture (SGR через crossterm) — только когда мышь включена.
        if self.mouse_capture {
            crossterm::execute!(out, crossterm::event::EnableMouseCapture,)?;
        }

        if self.kitty_keyboard {
            crossterm::execute!(
                out,
                crossterm::event::PushKeyboardEnhancementFlags(
                    crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | crossterm::event::KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
                )
            )?;
        }

        if self.bracketed_paste {
            crossterm::execute!(out, crossterm::event::EnableBracketedPaste)?;
        }

        if self.focus_events {
            crossterm::execute!(out, crossterm::event::EnableFocusChange)?;
        }

        out.flush()?;
        Ok(())
    }

    /// Выключить всё, что включил `enable_all` (при завершении). Идемпотентно:
    /// последовательности `l` безопасны, даже если `h` не отправляли.
    pub fn disable_all(&self, out: &mut impl Write) -> io::Result<()> {
        if self.mouse_capture {
            crossterm::execute!(out, crossterm::event::DisableMouseCapture,)?;
        }

        // Если кадр оборвался между `?2026h` и `?2026l` (паника внутри
        // `draw`), без этого терминал остаётся в режиме синхронного
        // обновления и после выхода клиента продолжает молчать.
        if self.synchronized_updates {
            crossterm::execute!(out, crossterm::terminal::EndSynchronizedUpdate)?;
        }

        if self.kitty_keyboard {
            crossterm::execute!(out, crossterm::event::PopKeyboardEnhancementFlags)?;
        }

        if self.bracketed_paste {
            crossterm::execute!(out, crossterm::event::DisableBracketedPaste)?;
        }

        if self.focus_events {
            crossterm::execute!(out, crossterm::event::DisableFocusChange)?;
        }

        out.flush()?;
        Ok(())
    }
}

/// Обнаружить мультиплексор.
fn detect_multiplexer() -> Option<Multiplexer> {
    if std::env::var("TMUX").is_ok() {
        return Some(Multiplexer::Tmux);
    }
    // screen не имеет специфичной env-переменной, проверяем TERM
    if let Ok(term) = std::env::var("TERM") {
        if term.starts_with("screen") {
            return Some(Multiplexer::Screen);
        }
    }
    None
}

/// Проверить truecolor через COLORTERM.
fn detect_true_color() -> bool {
    matches!(
        std::env::var("COLORTERM").as_deref(),
        Ok("truecolor") | Ok("24bit")
    )
}

/// Определить глубину цвета с учётом NO_COLOR и лестницы деградации.
fn resolve_color_depth(true_color: bool) -> ColorDepth {
    // NO_COLOR (no-color.org)
    if std::env::var("NO_COLOR").is_ok() && !std::env::var("NO_COLOR").unwrap().is_empty() {
        return ColorDepth::Color8;
    }

    if true_color {
        return ColorDepth::TrueColor;
    }

    // TERM содержит "256" или "direct"
    if let Ok(term) = std::env::var("TERM") {
        if term.contains("256") || term.contains("direct") || term.contains("truecolor") {
            return ColorDepth::Color256;
        }
        if term.contains("color") {
            return ColorDepth::Color16;
        }
    }

    ColorDepth::Color8
}

/// Поддерживает ли терминал DEC-2026 (synchronized update).
///
/// Спрашиваем окружение, а не пробуем написать в терминал: `TERM_PROGRAM`
/// выставляют эмуляторы, у которых режим реализован. Ошибка в «не ту
/// сторону» стоит ровно две проигнорированных последовательности на кадр —
/// терминал без DEC-2026 их просто не замечает, — тогда как пробная запись
/// оставляла на экране неподтверждённый `?2026h`.
fn detect_synchronized_updates() -> bool {
    matches!(
        std::env::var("TERM_PROGRAM").as_deref(),
        Ok("kitty") | Ok("WezTerm") | Ok("ghostty") | Ok("contour") | Ok("iTerm.app")
    )
}

/// Интеграция с ratatui: обёртка для отрисовки с synchronized update.
///
/// Если терминал поддерживает synchronized updates, рендер оборачивается
/// в `BeginSynchronizedUpdate` / `EndSynchronizedUpdate` для устранения tearing.
pub fn render_with_sync<T, F>(
    caps: &TerminalCapabilities,
    terminal: &mut ratatui::Terminal<T>,
    draw: F,
) -> color_eyre::Result<()>
where
    T: ratatui::backend::Backend,
    F: FnOnce(&mut ratatui::Frame),
{
    // Обход рамок — после отрисовки, но до flush: клетки можно править, пока
    // кадр не ушёл в терминал.
    let mut draw = Some(draw);
    let mut frame = |f: &mut ratatui::Frame| {
        if let Some(draw) = draw.take() {
            draw(f);
        }
        reassert_borders(f.buffer_mut());
        shield_vs16_shadows(f.buffer_mut());
    };
    let result = if caps.synchronized_updates {
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, crossterm::terminal::BeginSynchronizedUpdate)?;
        let r = terminal.draw(&mut frame);
        crossterm::execute!(stdout, crossterm::terminal::EndSynchronizedUpdate)?;
        r
    } else {
        terminal.draw(&mut frame)
    };
    result
        .map(|_| ())
        .map_err(|e| color_eyre::eyre::eyre!("Render error: {e}"))
}

/// Клетки рамки обязаны уходить в терминал каждый кадр и только с абсолютной
/// позиции.
///
/// Терминал тратит на часть глифов больше ячеек, чем посчитала наша модель
/// ([`crate::wrap::extra`], замер 2026-12), и после такого глифа остаток строки
/// едет вправо. Пробелам дрейф не вредит, рамке смертелен: правый уголок
/// уезжает за край, а `previous`-буфер остаётся уверен, что рамка на месте, —
/// дифф в неё не приедет уже никогда. Именно это и показал тап байтов
/// потерянного кадра: в поток не ушло ни одной печати в колонку 127.
///
/// Клетка с `AlwaysUpdate` попадает в дифф независимо от `previous`, а между ней
/// и предыдущей записанной клеткой стоят неизменённые пробелы, поэтому бэкенд
/// обязан поставить перед ней `MoveTo`: рамка встанет там, где ей положено, а не
/// там, куда её сдвинул дрейф.
///
/// Класс символов — весь рамочный блок `U+2500..=U+257F`, включая горизонтали.
/// С горизонталями я ошибся: тап потерянного кадра показал `│` в колонке 1
/// строки нижнего `└──┘`, куда за кадр не приехало ни одной записи, — то есть
/// залежавшийся вертикальный разделитель переживает кадр именно под
/// горизонталью, которую дифф счёл совпавшей.
fn reassert_borders(buffer: &mut ratatui::buffer::Buffer) {
    for position in buffer.area().positions() {
        let Some(cell) = buffer.cell_mut(position) else {
            continue;
        };
        let border = cell
            .symbol()
            .chars()
            .next()
            .is_some_and(|c| ('\u{2500}'..='\u{257F}').contains(&c));
        if border {
            cell.set_diff_option(ratatui::buffer::CellDiffOption::AlwaysUpdate);
        }
    }
}

/// Клетка-тень широкого кластера с VS16 не обязана попадать в терминал.
///
/// Дифф ratatui считает такую запись «workaround'ом» для терминалов, которые
/// сами не очищают вторую клетку широкого глифа (`ratatui-core::buffer::diff`,
/// признак `contains_vs16`), и пишет в тень пробел — без `MoveTo`, потому что
/// по своему расчёту курс уже стоит в тени. Терминал, заплативший за кластер
/// две клетки, стоит на клетку правее: пробел прилетает в соседний глиф, а
/// остаток строки уезжает вправо и за краем переносится. Замеры 2026-12:
/// capture-pane после явной записи пробела в тень `✌️` отдаёт две пустые клетки
/// вместо глифа, а тап потерянного кадра показал пробел сразу за `✌️` и правый
/// уголок рамки, перенесённый в колонку 1 следующей строки.
///
/// tmux (и по замерам kitty) тень чистят сами, когда печатают широкий глиф,
/// поэтому покрытую клетку помечаем `Skip`: дифф обязан оставлять её в покое.
/// Пустой знак здесь не случайность — тень обязана быть пустой; если в неё
/// приехало содержимое, строка свёрстана неверно и клетку надо писать, а не
/// прятать.
fn shield_vs16_shadows(buffer: &mut ratatui::buffer::Buffer) {
    use ratatui::buffer::CellWidth;

    let (rows, columns) = (buffer.area().height, buffer.area().width);
    for y in 0..rows {
        let mut x = 0u16;
        while x < columns {
            let (width, shadowed) = match buffer.cell((x, y)) {
                Some(cell) => {
                    let width = cell.cell_width().max(1);
                    (
                        width,
                        width > 1 && cell.symbol().chars().any(|c| c == '\u{FE0F}'),
                    )
                }
                None => break,
            };
            if shadowed {
                for dx in 1..width {
                    let Some(shadow) = buffer.cell_mut((x + dx, y)) else {
                        break;
                    };
                    if shadow.symbol().is_empty() || shadow.symbol() == " " {
                        shadow.set_diff_option(ratatui::buffer::CellDiffOption::Skip);
                    }
                }
            }
            x += width;
        }
    }
}

/// Аргумент OSC-последовательности: без управляющих символов, не длиннее
/// `limit` символов.
///
/// Управляющий символ заменяется пробелом, а не вырезается: текст остаётся
/// читаемым и видно, что на его месте что-то было. Отсечка идёт по символам,
/// а не байтам, иначе обрезка многобайтового текста упала бы в середину
/// символа.
fn osc_arg(text: &str, limit: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(limit)
        .collect()
}

/// Собрать OSC 777-последовательность.
///
/// `title` — ник или JID, `body` — текст сообщения: оба приходят из сети. OSC
/// заканчивается BEL или ST, поэтому без [`osc_arg`] одно вложенное управление
/// из чужого сообщения закрывало бы последовательность раньше времени, а
/// терминал читал бы остаток как свою команду.
pub fn osc777_sequence(title: &str, body: &str) -> String {
    format!(
        "\x1b]777;notify;{};{}\x1b\\",
        osc_arg(title, 80),
        osc_arg(body, 400)
    )
}

/// Отправить OSC 777 desktop-уведомление.
///
/// Используется, когда терминал не в фокусе — показывает native toast
/// (notify-osd, GNOME Shell, etc.).
pub fn notify_osc777(title: &str, body: &str) {
    use std::io::Write;
    // OSC 777: ESC ] 777 ; notify ; <title> ; <text> ST
    let _ = write!(std::io::stdout(), "{}", osc777_sequence(title, body));
    let _ = std::io::stdout().flush();
}

/// Куда обязан попасть отчёт о панике.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicAction {
    /// Только в журнал. Паника рабочего потока: TUI жив и продолжает рисовать
    /// кадры, поэтому дефолтный хук печатает трейс в stderr прямо поверх
    /// нарисованной строки.
    LogOnly,
    /// Вернуть терминал первичному экрану и напечатать отчёт: паника потока
    /// TUI, где кадр всё равно дорисовывать некому.
    RestoreThenPrint,
}

/// Куда отправлять отчёт о панике из текущего потока.
///
/// `tui_thread == None` — альтернативного экрана нет (CLI-подкоманды, время до
/// `run_tui` и после него), поэтому печатаем как обычно: экрану вредить нечем.
pub fn panic_action(
    current: std::thread::ThreadId,
    tui_thread: Option<std::thread::ThreadId>,
) -> PanicAction {
    match tui_thread {
        Some(tui) if tui != current => PanicAction::LogOnly,
        _ => PanicAction::RestoreThenPrint,
    }
}

/// Отчёт о панике: поток, сообщение, место и трейс.
///
/// Поток и место — обязательны. Отчёт фоновой паники попадает в журнал, где
/// среди строк `tracing` у него ровно один шанс быть опознанным: без имени
/// потока и файла с номером строки его не с чем сопоставить по времени.
pub fn panic_report(info: &std::panic::PanicHookInfo<'_>) -> String {
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<без имени>");
    let message = info.payload_as_str().unwrap_or("<payload без текста>");
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "неизвестно".to_string());
    format!(
        "поток `{name}`: {message}\nместо: {location}\nтрейс:\n{}",
        std::backtrace::Backtrace::force_capture()
    )
}

/// Поток с активным альтернативным экраном. `None` — экрана нет.
///
/// Состояние читается в момент паники, а не запоминается при установке хука:
/// после штатного выхода TUI stderr снова принадлежит оболочке, и прятать там
/// панику было бы уже вредно.
pub type TuiThreadState = Arc<Mutex<Option<std::thread::ThreadId>>>;

static TUI_THREAD: std::sync::OnceLock<TuiThreadState> = std::sync::OnceLock::new();

fn tui_thread_state() -> TuiThreadState {
    TUI_THREAD
        .get_or_init(|| Arc::new(Mutex::new(None)))
        .clone()
}

/// Записать (или стереть) поток, которому принадлежит экран.
pub fn set_tui_thread(thread: Option<std::thread::ThreadId>) {
    let state = tui_thread_state();
    *state.lock().unwrap_or_else(|e| e.into_inner()) = thread;
}

/// Хук, решивший судьбу отчёта и отдавший его обработчику.
pub type BoxedPanicHook = Box<dyn Fn(&std::panic::PanicHookInfo) + Send + Sync + 'static>;

pub fn make_panic_hook<H>(state: TuiThreadState, handler: H) -> BoxedPanicHook
where
    H: Fn(PanicAction, String) + Send + Sync + 'static,
{
    Box::new(move |info| {
        let tui_thread = *state.lock().unwrap_or_else(|e| e.into_inner());
        handler(
            panic_action(std::thread::current().id(), tui_thread),
            panic_report(info),
        )
    })
}

/// Хук обязан ставиться ровно один раз: `set_hook` не наслаивается, а второй
/// вызов стёр бы первый вместе с уже сохранённым поведением.
static PANIC_HOOK_INSTALLED: std::sync::Once = std::sync::Once::new();

/// Забрать экран у паники: трейс не должен печататься поверх кадра.
///
/// Вызывается из `run_tui` после `TerminalGuard::arm`. Дальше возможно одно из
/// двух: паника рабочего потока (загрузка файла на HTTP Upload, control-сокет,
/// поток XMPP) — `tokio` перехватит unwind, приложение выживет, а дефолтный
/// хук уже исписал бы строку, на которую смотрит пользователь; ratatui про те
/// байты ничего не знает, значит, diff туда больше не приедет и хвост строки
/// останется съеденным до полной перерисовки. Либо паника самого потока TUI —
/// тогда терминал сначала возвращается в обычный режим и лишь потом печатается
/// причина, чтобы пользователь не остался в alternate screen с включённым
/// mouse capture.
pub fn install_panic_hook(caps: &TerminalCapabilities) {
    let tui_thread = std::thread::current().id();
    set_tui_thread(Some(tui_thread));
    let caps = caps.clone();
    PANIC_HOOK_INSTALLED.call_once(|| {
        std::panic::set_hook(make_panic_hook(tui_thread_state(), move |action, report| {
            match action {
                PanicAction::LogOnly => {
                    tracing::error!("паника рабочего потока, экран не тронут:\n{report}");
                }
                PanicAction::RestoreThenPrint => {
                    let mut out = io::stdout();
                    let _ = crossterm::terminal::disable_raw_mode();
                    let _ = caps.disable_all(&mut out);
                    let _ = crossterm::execute!(out, crossterm::terminal::LeaveAlternateScreen);
                    let _ = out.flush();
                    eprintln!("{report}");
                }
            }
        }));
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::{Buffer, Cell, CellDiffOption, CellWidth};
    use ratatui::layout::Rect;

    /// Хук — глобальное состояние процесса, поэтому тесты на него идут строго
    /// по одному: иначе два теста перетыкают hook'ом друг друга.
    static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

    type Recorded = Arc<Mutex<Vec<(PanicAction, String)>>>;

    /// Терминал доплачивает ячейку за часть глифов, и после такого глифа остаток
    /// строки уезжает вправо. Правая рамка при этом остаётся единственной клеткой
    /// на своём месте: `previous` уверен, что она корректна, — и дифф в неё не
    /// приезжает никогда. Клетки рамки обязаны уходить в терминал всегда.
    #[test]
    fn test_border_cells_are_never_left_to_the_cache() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 10, 3));
        buffer.cell_mut((0, 0)).unwrap().set_symbol("\u{2502}");
        buffer.cell_mut((9, 0)).unwrap().set_symbol("\u{2518}");
        buffer.cell_mut((3, 1)).unwrap().set_symbol("\u{270C}");
        buffer.cell_mut((4, 1)).unwrap().set_symbol("\u{2500}");
        buffer.cell_mut((6, 1)).unwrap().set_symbol("\u{2588}");
        buffer.cell_mut((5, 1))
            .unwrap()
            .set_symbol("\u{043f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}");

        reassert_borders(&mut buffer);

        assert_eq!(
            buffer.cell_mut((0, 0)).unwrap().diff_option,
            CellDiffOption::AlwaysUpdate,
            "левая рамка должна пересылаться каждый кадр"
        );
        assert_eq!(
            buffer.cell_mut((9, 0)).unwrap().diff_option,
            CellDiffOption::AlwaysUpdate,
            "правый уголок стоит там, куда после широкого глифа терминал уже не доезжает"
        );
        assert_eq!(
            buffer.cell_mut((3, 1)).unwrap().diff_option,
            CellDiffOption::None,
            "содержимому не положено попадать в дифф против себя же"
        );
        assert_eq!(
            buffer.cell_mut((4, 1)).unwrap().diff_option,
            CellDiffOption::AlwaysUpdate,
            "под горизонталью тоже способен залежаться вертикальный разделитель: \
             тап потерянного кадра показал `│` в колонке 1 строки, где буфер держит `─`, \
             и за кадр в эту клетку не приехало ни одной записи"
        );
        assert_eq!(
            buffer.cell_mut((6, 1)).unwrap().diff_option,
            CellDiffOption::None,
            "блочные элементы (U+2580..=U+259F) — не рамка: их дрейф не касается"
        );
        assert_eq!(
            buffer.cell_mut((5, 1)).unwrap().diff_option,
            CellDiffOption::None,
            "текст остаётся на милости диффа"
        );
    }

    /// Терминал платит вторую клетку за спора́нный глиф в обеих формах, а наша
    /// модель — только если в кластере лежит VS16. Без VS16 клетка уезжает: `✌`
    /// для нас узкий, для терминала широкий. Это оправдывает [`crate::wrap`],
    /// дописывающий VS16 спорным скалярам, — и означает, что после `✌️` курс
    /// терминала стоит там же, где считает буфер.
    #[test]
    fn test_the_vs16_form_is_the_one_our_model_charges_two_cells_for() {
        let mut bare = Cell::default();
        bare.set_symbol("\u{270C}");
        let mut widened = Cell::default();
        widened.set_symbol("\u{270C}\u{FE0F}");
        assert_eq!(
            bare.cell_width(),
            1,
            "голый U+270C наша модель считает узким"
        );
        assert_eq!(
            widened.cell_width(),
            2,
            "с VS16 — широким, как его считает tmux (замер DSR 2026-12)"
        );
    }

    /// Дифф ratatui для широкой клетки с VS16 дописывает пробел в соседнюю
    /// клетку — «workaround» для терминалов, которые сами не очищают тень
    /// широкого глифа (`ratatui-core::buffer::diff`, `contains_vs16`). tmux её
    /// очищает, а любая запись в тень глиф стирает: capture-pane после `ESC[H
    /// ✌️` + `ESC[G ' '` вместо `✌️` отдаёт две пустые клетки (замер 2026-12).
    /// Хуже того, запись уходит без `MoveTo` — терминал, который уже отшагнул
    /// две клетки за `✌️`, ставит пробел на клетку правее, и остаток строки
    /// едет вправо: тап потерянного кадра показывал пробел сразу за `✌️`, а
    /// правый уголок рамки — перенесённым в колонку 1 следующей строки.
    #[test]
    fn test_the_shadow_of_a_vs16_cluster_never_reaches_the_terminal() {
        let mut previous = Buffer::empty(Rect::new(0, 0, 6, 1));
        for x in 0..6 {
            previous.cell_mut((x, 0)).unwrap().set_symbol("A");
        }
        let mut current = Buffer::empty(Rect::new(0, 0, 6, 1));
        current.cell_mut((0, 0)).unwrap().set_symbol("\u{270C}\u{FE0F}");
        current.cell_mut((2, 0)).unwrap().set_symbol("B");

        shield_vs16_shadows(&mut current);

        let updates: Vec<(u16, u16)> = previous
            .diff(&current)
            .iter()
            .map(|(x, y, _)| (*x, *y))
            .collect();
        assert!(
            updates.contains(&(0, 0)),
            "сам кластер обязан уйти в терминал: {updates:?}"
        );
        assert!(
            !updates.contains(&(1, 0)),
            "писать в клетку-тень широкого кластера нельзя: {updates:?}"
        );
        assert!(
            updates.contains(&(2, 0)),
            "клетка за тенью — обычная, её писать можно: {updates:?}"
        );
    }

    fn foreign_thread_id() -> std::thread::ThreadId {
        std::thread::spawn(std::thread::current)
            .join()
            .expect("эталонный поток")
            .id()
    }

    fn record_panic_in_named_thread(
        thread_name: &str,
        tui_thread: Option<std::thread::ThreadId>,
        body: impl FnOnce() + Send + 'static,
    ) -> Vec<(PanicAction, String)> {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sink: Recorded = Default::default();
        let hook_sink = sink.clone();
        let state: TuiThreadState = Arc::new(Mutex::new(tui_thread));
        let previous = std::panic::take_hook();
        std::panic::set_hook(make_panic_hook(state, move |action, report| {
            hook_sink
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((action, report));
        }));
        let joined = std::thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(body)
            .expect("поток для паники")
            .join();
        std::panic::set_hook(previous);
        assert!(
            joined.is_err(),
            "тело обязано запаниковать, иначе хук не вызывался"
        );
        let recorded = sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
        recorded
    }

    /// Паника фоновой задачи (загрузка файла, control-сокет, поток XMPP) не
    /// имеет права попасть на экран: `tokio::spawn` перехватывает unwind,
    /// приложение продолжает работать, а хук уже напечатал трейс поверх строки,
    /// в которую смотрит пользователь. Дыры в таком месте буфер ratatui не
    /// видит вовсе — значит, diff туда не приедет никогда, и хвост строки
    /// остаётся съеденным до полной перерисовки.
    #[test]
    fn test_worker_thread_panic_is_never_printed_over_the_frame() {
        let me = std::thread::current().id();
        let other = foreign_thread_id();
        assert_ne!(me, other, "потоки обязаны различаться");

        let recorded = record_panic_in_named_thread(
            "bg-upload",
            Some(other),
            || panic!("украдено 3 символа из хвоста"),
        );
        let ours = recorded
            .iter()
            .find(|(_, report)| report.contains("украдено 3 символа из хвоста"))
            .unwrap_or_else(|| panic!("отчёт о панике не дошёл до обработчика: {recorded:?}"));
        assert_eq!(
            ours.0,
            PanicAction::LogOnly,
            "паника рабочего потока обязана гаситься в журнале, а не печататься на экран"
        );
    }

    /// А паника потока TUI, наоборот, обязана вернуть терминал и быть
    /// напечатанной: пользователь не должен остаться в alternate screen с
    /// включённым mouse capture и без объяснения причины.
    #[test]
    fn test_tui_thread_panic_is_reported_to_the_terminal() {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let me = std::thread::current().id();
        let sink: Recorded = Default::default();
        let hook_sink = sink.clone();
        let state: TuiThreadState = Arc::new(Mutex::new(Some(me)));
        let previous = std::panic::take_hook();
        std::panic::set_hook(make_panic_hook(state, move |action, report| {
            hook_sink
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((action, report));
        }));
        let caught = std::panic::catch_unwind(|| panic!("кадр дорисовывать некому"));
        std::panic::set_hook(previous);
        assert!(caught.is_err(), "паника обязана дойти до хука");

        let recorded = sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let ours = recorded
            .iter()
            .find(|(_, report)| report.contains("кадр дорисовывать некому"))
            .unwrap_or_else(|| panic!("отчёт о панике не дошёл: {recorded:?}"));
        assert_eq!(
            ours.0,
            PanicAction::RestoreThenPrint,
            "паника потока TUI обязана вернуть терминал и напечатать причину"
        );
    }

    /// В журнал обязаны попадать поток, место и трейс, а не только текст
    /// сообщения: иначе отчёт о панике фоновой задачи не с чем сопоставить по
    /// времени с дырой на экране.
    #[test]
    fn test_panic_report_names_the_thread_and_the_location() {
        let recorded = record_panic_in_named_thread("bg-control-socket", None, || {
            panic!("нет геометрии")
        });
        let (_, report) = recorded
            .into_iter()
            .find(|(_, r)| r.contains("нет геометрии"))
            .expect("отчёт обязан быть");
        assert!(
            report.contains("bg-control-socket"),
            "отчёт обязан называть поток: {report}"
        );
        assert!(
            report.contains("terminal.rs"),
            "отчёт обязан называть место паники: {report}"
        );
    }

    /// Паниковать может зависимость, и `panic!("текст")` — не единственный вид
    /// payload: `panic!("{}", owned)` даёт `String`. Терять из-за этого отчёт
    /// нельзя — паники внутри `tokio-xmpp`, `rusqlite` или `tui-textarea` и есть
    /// главные подозреваемые в испорченном кадре.
    #[test]
    fn test_panic_report_survives_a_non_str_payload() {
        let detail = String::from("rusqlite откусил хвост строки");
        let recorded =
            record_panic_in_named_thread("bg-xmpp", Some(foreign_thread_id()), move || {
                panic!("{detail}");
            });
        let ours = recorded
            .iter()
            .find(|(_, report)| report.contains("откусил хвост строки"))
            .unwrap_or_else(|| panic!("String payload не попал в отчёт: {recorded:?}"));
        assert_eq!(ours.0, PanicAction::LogOnly);
    }

    /// Вне альтернативного экрана прятать панику вредно: CLI-подкоманды
    /// (`secret set`), время до `run_tui` и после штатного выхода — это обычный
    /// терминал, и сообщение об ошибке там единственное.
    #[test]
    fn test_panic_action_keeps_the_report_visible_without_the_tui() {
        let me = std::thread::current().id();
        let other = foreign_thread_id();
        assert_eq!(
            panic_action(me, None),
            PanicAction::RestoreThenPrint,
            "экрана нет — печатаем как обычно"
        );
        assert_eq!(
            panic_action(me, Some(me)),
            PanicAction::RestoreThenPrint,
            "паника потока TUI: сначала вернуть терминал, потом печатать"
        );
        assert_eq!(
            panic_action(me, Some(other)),
            PanicAction::LogOnly,
            "чужой поток при активном экране — только журнал"
        );
    }

    #[test]
    fn test_env_var_dependent() {
        let _env = crate::EnvGuard::lock();
        // Все env-var тесты в одном — race condition на глобальном окружении
        let saved_color = std::env::var("COLORTERM").ok();
        let saved_term = std::env::var("TERM").ok();
        let saved_tmux = std::env::var("TMUX").ok();
        let saved_no_color = std::env::var("NO_COLOR").ok();

        // ---- detect_true_color ----
        std::env::set_var("COLORTERM", "truecolor");
        assert!(detect_true_color());
        std::env::set_var("COLORTERM", "24bit");
        assert!(detect_true_color());
        std::env::set_var("COLORTERM", "something-else");
        assert!(!detect_true_color());

        // ---- resolve_color_depth ----
        std::env::set_var("COLORTERM", "truecolor");
        std::env::remove_var("NO_COLOR");
        assert_eq!(resolve_color_depth(true), ColorDepth::TrueColor);

        std::env::remove_var("COLORTERM");
        std::env::set_var("NO_COLOR", "1");
        std::env::set_var("TERM", "xterm-256color");
        assert_eq!(resolve_color_depth(false), ColorDepth::Color8);

        std::env::remove_var("COLORTERM");
        std::env::set_var("NO_COLOR", "");
        std::env::set_var("TERM", "xterm-256color");
        assert_eq!(resolve_color_depth(false), ColorDepth::Color256);

        std::env::set_var("TERM", "xterm-color");
        assert_eq!(resolve_color_depth(false), ColorDepth::Color16);

        std::env::set_var("TERM", "vt100");
        assert_eq!(resolve_color_depth(false), ColorDepth::Color8);

        // ---- detect_multiplexer ----
        std::env::set_var("TMUX", "/tmp/tmux-1234/default");
        std::env::set_var("TERM", "screen.xterm-256color");
        assert_eq!(detect_multiplexer(), Some(Multiplexer::Tmux));

        std::env::remove_var("TMUX");
        std::env::set_var("TERM", "screen.xterm-256color");
        assert_eq!(detect_multiplexer(), Some(Multiplexer::Screen));

        std::env::remove_var("TMUX");
        std::env::set_var("TERM", "xterm-256color");
        assert_eq!(detect_multiplexer(), None);

        // ---- Восстановление ----
        if let Some(v) = saved_color {
            std::env::set_var("COLORTERM", v);
        } else {
            std::env::remove_var("COLORTERM");
        }
        if let Some(v) = saved_term {
            std::env::set_var("TERM", v);
        } else {
            std::env::remove_var("TERM");
        }
        if let Some(v) = saved_tmux {
            std::env::set_var("TMUX", v);
        } else {
            std::env::remove_var("TMUX");
        }
        if let Some(v) = saved_no_color {
            std::env::set_var("NO_COLOR", v);
        } else {
            std::env::remove_var("NO_COLOR");
        }
    }

    /// DEC-2026 включается только там, где он реализован, и всегда снимается
    /// при выходе: `?2026h` без парного `?2026l` — это терминал, который после
    /// краха клиента перестал выводить что-либо.
    #[test]
    fn test_synchronized_updates_are_opt_in_and_always_closed() {
        let _env = crate::EnvGuard::lock();
        let saved = std::env::var("TERM_PROGRAM").ok();

        std::env::remove_var("TERM_PROGRAM");
        assert!(
            !detect_synchronized_updates(),
            "неизвестный терминал — режим не включаем"
        );
        std::env::set_var("TERM_PROGRAM", "kitty");
        assert!(detect_synchronized_updates(), "kitty реализует DEC-2026");
        std::env::set_var("TERM_PROGRAM", "Apple_Terminal");
        assert!(
            !detect_synchronized_updates(),
            "Apple Terminal не реализует DEC-2026"
        );

        match saved {
            Some(v) => std::env::set_var("TERM_PROGRAM", v),
            None => std::env::remove_var("TERM_PROGRAM"),
        }

        let mut caps = TerminalCapabilities::default();
        let mut out = Vec::new();
        caps.disable_all(&mut out).expect("выключение в буфер");
        let seq = String::from_utf8(out).expect("последовательности ASCII");
        assert!(
            !seq.contains("?2026"),
            "без поддержки ничего не шлём: {seq:?}"
        );

        caps.synchronized_updates = true;
        let mut out = Vec::new();
        caps.disable_all(&mut out).expect("выключение в буфер");
        let seq = String::from_utf8(out).expect("последовательности ASCII");
        assert!(
            seq.contains("?2026l"),
            "включённый режим обязан сниматься: {seq:?}"
        );
    }

    /// Захват мыши — следствие `ui.mouse.enabled`, а не результат детекта.
    /// Пока `enable_all` слал `?1000h…?1006h` безусловно, при
    /// `mouse.enabled = false` терминал лишался колеса скролла и выделения
    /// текста, а `handle_mouse` всё равно игнорировал каждое событие.
    #[test]
    fn test_mouse_capture_follows_the_config() {
        let mut caps = TerminalCapabilities::default();
        assert!(!caps.mouse_capture, "по умолчанию мышь не захватываем");

        let mut out = Vec::new();
        caps.enable_all(&mut out).expect("включение в буфер");
        let seq = String::from_utf8(out).expect("последовательности ASCII");
        assert!(
            !seq.contains("?1003h"),
            "без mouse_capture мышь не включаем: {seq:?}"
        );

        caps.mouse_capture = true;
        let mut out = Vec::new();
        caps.enable_all(&mut out).expect("включение в буфер");
        let seq = String::from_utf8(out).expect("последовательности ASCII");
        assert!(
            seq.contains("?1003h"),
            "с mouse_capture мышь включается: {seq:?}"
        );

        caps.mouse_capture = false;
        let mut out = Vec::new();
        caps.disable_all(&mut out).expect("выключение в буфер");
        let seq = String::from_utf8(out).expect("последовательности ASCII");
        assert!(
            !seq.contains("?1003l"),
            "выключение симметрично включению: {seq:?}"
        );
    }

    #[test]
    fn test_terminal_capabilities_default() {
        let caps = TerminalCapabilities::default();
        assert!(!caps.kitty_keyboard);
        assert!(!caps.synchronized_updates);
        assert!(!caps.true_color);
        assert!(caps.pixel_dimensions.is_none());
        assert!(caps.multiplexer.is_none());
        assert_eq!(caps.color_depth, ColorDepth::Color256);
    }

    /// OSC заканчивается BEL (`\x07`) или ST (`ESC \`). Заголовок и тело
    /// уведомления приходят из сети — из ника собеседника или тела сообщения, —
    /// и пока они вставлялись как есть, один `\x07` закрывал `]777` раньше
    /// времени, а остаток терминал читал как собственную команду: сменить
    /// заголовок окна, положить мусор в буфер обмена по OSC 52, стереть экран.
    #[test]
    fn test_osc777_cannot_be_hijacked_by_remote_text() {
        let seq = osc777_sequence("alice@example.org", "привет\x07\x1b]0;pwned\x07\x1b[2J");
        let head = "\x1b]777;notify;alice@example.org;";
        assert!(seq.starts_with(head), "формат OSC 777: {seq:?}");
        assert!(
            seq.ends_with("\x1b\\"),
            "последовательность должна быть закрыта ST: {seq:?}"
        );

        let inner = &seq[head.len()..seq.len() - "\x1b\\".len()];
        assert!(
            !inner.contains('\x07') && !inner.contains('\x1b'),
            "из тела утек разделитель OSC: {inner:?}"
        );
        assert!(
            inner.contains("привет"),
            "текст не должен исчезать: {inner:?}"
        );
        assert!(
            inner.contains("pwned"),
            "управляющий символ — пробел, а не цензура: {inner:?}"
        );
    }

    /// Разумный предел: уведомление пишется в тот же stdout, что и кадр, и
    /// длинное сообщение не должно затапливать терминал.
    #[test]
    fn test_osc777_bounds_the_write() {
        let long = "а".repeat(4000);
        let seq = osc777_sequence("peer@example.org", &long);
        assert!(
            seq.chars().count() < 600,
            "уведомление не ограничено: {} символов",
            seq.chars().count()
        );
        // Обрезка не должна резать многобайтовый символ посередине.
        assert!(std::str::from_utf8(seq.as_bytes()).is_ok());
    }
}
