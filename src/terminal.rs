//! Terminal capabilities detection и интеграция с продвинутыми протоколами.
//!
//! Probe при старте: kitty keyboard protocol, synchronized updates,
//! bracketed paste, focus events, truecolor, pixel dimensions.
//! Результаты кэшируются в `TerminalCapabilities` на сессию.

use std::io::{self, Write};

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
    let result = if caps.synchronized_updates {
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, crossterm::terminal::BeginSynchronizedUpdate)?;
        let r = terminal.draw(draw);
        crossterm::execute!(stdout, crossterm::terminal::EndSynchronizedUpdate)?;
        r
    } else {
        terminal.draw(draw)
    };
    result
        .map(|_| ())
        .map_err(|e| color_eyre::eyre::eyre!("Render error: {e}"))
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
