//! Стенд «съедаемого хвоста»: сверяет ЭКРАН ТЕРМИНАЛА с буфером ratatui.
//!
//! `TestBackend` сравнивает БУФЕРЫ, а в терминал уезжает `diff` между кадрами.
//! Симптом, который описывает пользователь (последние символы строки пропали,
//! копия из буфера полная, перерисовка меню/resize возвращает символы), может
//! означать ровно одно: ячейка на экране пуста, а в `previous`-буфере ratatui
//! стоит нужный символ, — тогда дифф туда никогда не поедет и дыра проживёт до
//! полной перерисовки. Проверить это по буферам невозможно в принципе; нужно
//! спросить сам терминал, что на его экране.
//!
//! Спрашиваем у tmux: `tmux capture-pane -p` отдаёт сетку панели так, как её
//! разобрал tmux, то есть байты нашего потока уже прожиты настоящим
//! эмулятором. Дальше на каждом кадре сравниваем:
//!
//! * `want` — строки буфера ratatui (то, что мы ХОТИМ видеть);
//! * `got`  — строки панели (то, что терминал реально показывает).
//!
//! Расхождение после серии повторных захватов = устойчивая дыра: поток кадров
//! её не установил, а дифф чинить не станет. Это и есть искомый дефект.
//!
//! Задержку разбора tmux от устойчивой дыры отличает повторный захват: свежий
//! кадр ещё не разобран — через десятки миллисекунд разберётся. Настоящая дыра
//! от перезахвата не исчезает (дифф не шлёт то, что `previous` уже «знает»),
//! поэтому о ней сообщаем только когда расхождение пережило все повторы.
//!
//! `--inject N` внедряет в кадр N стирание строки мимо рендера (`ESC[K` прямо в
//! stdout, как это делают `notify_osc777`/OSC 52 между кадрами) и обязана её
//! поймать: если стенд не видит заведомо сделанную дыру, стенду нельзя верить.
//!
//! ## Что уже измерено этим стендом (kitty 0.51.1 → tmux, 235×58 и 240×58)
//!
//! * 200 кадров прокрутки — 0 расхождений;
//! * 200 кадров с включённым DEC 2026 (`TERM_PROGRAM=kitty`) — 0;
//! * 400 кадров + 60 циклов `tmux resize-pane` (120…240 колонок, 16…30 строк) — 0;
//! * 300 кадров с боевыми OSC 777/52 каждые 5 кадров, настоящим контекстным
//!   меню каждые 7 и живым трафиком каждые 11 — 0;
//! * самопроверка `--inject 3` — расхождение поймано, и оно пережило три
//!   следующих кадра, смену прокрутки и показ меню: дыру стенд видит.
//!
//! Оговорка, которую честнее знать, чем о ней молчать: tmux — промежуточный
//! эмулятор. Он сам пересобирает каждую строку панели и показывает наружу
//! СВОЮ сетку, поэтому pending-wrap и часть kitty-специфики из-под tmux просто
//! не наблюдаются. Чтобы сверять настоящий экран kitty, запускай вне tmux с
//! включённым `allow_remote_control yes` — тогда сработает канал
//! [`capture_kitty`].
//!
//! Запускать в том же стеке, где живёт симптом: kitty → tmux. Отчёт пишется в
//! файл (`--log`), потому что экран занят альтернативным буфером.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, MouseEventKind};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Clear};
use ratatui::Terminal;

use xmpp_tui::app::App;
use xmpp_tui::config::UiConfig;
use xmpp_tui::terminal::{notify_osc777, render_with_sync, TerminalCapabilities};
use xmpp_tui::theme::Theme;
use xmpp_tui::ui::{copy_via_osc52, show_context_menu, ui};

/// Сколько раз перезахватить панель, прежде чем признать расхождение устойчивым.
/// Между `write` в pty и разбором этой пачки tmux сервером проходит время; за
/// `CAPTURE_RETRIES * CAPTURE_DELAY` он успевает разобрать кадр даже под
/// нагрузкой, поэтому остаточное расхождение уже не задержка.
const CAPTURE_RETRIES: usize = 12;
const CAPTURE_DELAY: Duration = Duration::from_millis(12);

/// Параметры запуска (разобраны вручную: стенд не должен тянуть clap-вывод в
/// терминал, где и так идёт борьба за каждый символ).
struct Args {
    /// Кадры автопрокрутки; 0 — интерактивный режим (клавиши).
    frames: usize,
    /// Кадр, в который внедрить стирание строки мимо рендера (0 — не внедрять).
    inject: usize,
    messages: usize,
    log: PathBuf,
    /// Каждый N-й кадр — боевые OSC 777 (уведомление) и OSC 52 (копирование)
    /// мимо кадра (0 — не слать).
    osc_every: usize,
    /// Каждый N-й кадр — открыть/закрыть настоящее контекстное меню (0 — не надо).
    menu_every: usize,
    /// Каждый N-й кадр — новое сообщение в буфер и символ в поле ввода
    /// (0 — не надо).
    churn_every: usize,
    /// Кадр, на котором выложить в лог обе сетки целиком (буфер и панель) —
    /// чтобы спорить не о догадках, а о символах.
    dump: usize,
    /// Каждое N-е сообщение получает подозрительную кодовую точку в хвосте
    /// (0 — только обычный ASCII). Проверяет, сходится ли ШИРИНА символа у
    /// ratatui с шириной у терминала: разошлись — и вся остальная строка
    /// уезжает на ячейку, что и выглядит как съеденный хвост.
    weird: usize,
    /// Кадр, на котором фоновый поток паникует (0 — не паниковать). Трейс
    /// чужой паники — байты мимо кадра, то есть ровно тот писатель, дыру от
    /// которого дифф не закроет никогда.
    panic: usize,
    /// Не ставить паник-хук — чтобы на той же сетке сравнить «до» и «после» и
    /// не спорить о том, видит ли стенд следы трейса.
    no_hook: bool,
}

impl Args {
    fn parse() -> Self {
        let mut out = Args {
            frames: 40,
            inject: 3,
            messages: 40,
            log: PathBuf::from("/tmp/tail-eater.log"),
            osc_every: 0,
            menu_every: 0,
            churn_every: 0,
            dump: 0,
            weird: 0,
            panic: 0,
            no_hook: false,
        };
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < argv.len() {
            let (flag, value): (&str, Option<&str>) = match argv[i].split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (argv[i].as_str(), argv.get(i + 1).map(String::as_str)),
            };
            let number = |flag: &str| -> usize {
                value
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| panic!("{flag} ждёт число, получено {value:?}"))
            };
            // Флаг без значения съедает один аргумент, иначе следующий параметр
            // уехал бы в качестве его значения.
            let mut takes_value = true;
            match flag {
                "--frames" => out.frames = number("--frames"),
                "--inject" => out.inject = number("--inject"),
                "--messages" => out.messages = number("--messages"),
                "--osc-every" => out.osc_every = number("--osc-every"),
                "--menu-every" => out.menu_every = number("--menu-every"),
                "--churn-every" => out.churn_every = number("--churn-every"),
                "--dump" => out.dump = number("--dump"),
                "--weird" => out.weird = number("--weird"),
                "--panic" => out.panic = number("--panic"),
                "--no-hook" => {
                    out.no_hook = true;
                    takes_value = false;
                }
                "--log" => out.log = PathBuf::from(value.unwrap_or("/tmp/tail-eater.log")),
                other => panic!("неизвестный аргумент {other}"),
            }
            i += if argv[i].contains('=') || !takes_value { 1 } else { 2 };
        }
        out
    }
}

/// История, похожая на живую: ASCII-тело, разборная подписи времени и
/// отправителя, длина такая, чтобы перенос резал строки в разных колонках.
/// Каждый хвост кончается меткой `tailNNend` — по ней видно, съеден ли конец.
///
/// Сообщения заведомо длинные (≈400 символов): на широком окне короткие строки
/// не переносятся вовсе, а дыра живо именно на перенесённой строке, у самого
/// правого края — короткая история оставила бы стенд без объекта атаки.
fn history(count: usize, weird: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            let filler =
                "plain latin message with several ordinary ascii words, long enough to wrap";
            let tail = if weird != 0 && i.is_multiple_of(weird) {
                format!(" {}", weird_tail(i / weird))
            } else {
                String::new()
            };
            format!(
                "[2026-01-{:02} 0{:02}:{:02}:00] <bob@test> {filler} {filler} number {i} and a tail {i}tail{count}end{tail}",
                i % 28 + 1,
                i % 24,
                i % 60
            )
        })
        .collect()
}

/// Хвост с кодовой точкой, на которой ширина ratatui и ширина терминала
/// расходятся чаще всего: zero-width space, combining mark, emoji с
/// вариационным селектором, флаг-парный regional indicator, RTL mark и
/// управляющий символ из тела сообщения.
///
/// Смысл не в том, чтобы нарисовать красивое, а в том, чтобы поймать сдвиг:
/// если терминал отмерил этому символу другую ширину, чем буфер, вся остальная
/// строка уезжает на ячейку — для наблюдателя это ровно «съеденный хвост».
fn weird_tail(i: usize) -> &'static str {
    match i % 6 {
        0 => "zero\u{200b}width и хвост",
        1 => "combining cafe\u{301} и хвост",
        2 => "emoji \u{1F600}\u{FE0F} и хвост",
        3 => "flags \u{1F1FA}\u{1F1F8} и хвост",
        4 => "rtl \u{200f} mark и хвост",
        _ => "control \u{1} char и хвост",
    }
}

fn probe_app(messages: usize, weird: usize) -> App {
    let mut app = App::new(
        "probe@example.org".into(),
        None,
        UiConfig::default(),
        Theme::edge(),
        false,
        None,
    );
    let idx = app.buffers.get_or_create_chat("bob@test");
    for line in history(messages, weird) {
        app.buffers.buffers[idx].push(line);
    }
    app.activate_buffer(idx);
    app
}

/// Строки буфера ratatui так, как их увидит терминал: символы ячеек, а
/// «хвост»-пробел после широкого символа убирается (широкий символ занимает
/// две ячейки, вторую терминал не печатает).
fn want_rows(buf: &Buffer) -> Vec<String> {
    let (w, h) = (buf.area.width, buf.area.height);
    (0..h)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0u16;
            while x < w {
                // Ширина клетки (`ForcedWidth`) важнее суммы ширин скаляров:
                // нею шагают дифф и терминал (см. `screen_check::want_rows`).
                let cell = &buf[(x, y)];
                row.push_str(cell.symbol());
                x += cell.cell_width().max(1);
            }
            row.trim_end().to_string()
        })
        .collect()
}

/// Сетки панелей — одна и та же нормализация для любого источника.
fn normalize(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = text
        .replace("\r\n", "\n")
        .lines()
        .map(|l| l.trim_end().to_string())
        .collect();
    while rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    rows
}

/// Что показывает kitty напрямую (`kitty @ get-text`), когда приложения не
/// прикрыто tmux. Требует запущенный remote control (`kitty
/// --allow-remote-control` или `allow_remote_control yes` в kitty.conf).
///
/// Второй канал нужен не для удобства: tmux сам пересобирает каждую строку
/// панели своими `CSI H` и никогда не отдаёт kitty нашу pending-wrap, поэтому
/// часть семантики терминала из-под tmux просто не видна.
fn capture_kitty() -> Option<Vec<String>> {
    std::env::var("KITTY_WINDOW_ID").ok()?;
    let output = Command::new("kitty")
        .args(["@", "get-text", "--extent", "screen"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(normalize(&String::from_utf8_lossy(&output.stdout)))
}

/// Что терминал показывает сейчас: сначала сетка панели tmux (её видит сам
/// tmux, то есть наш поток байтов уже прожит эмулятором), иначе — kitty по
/// remote control. `None` — сверять нечем.
fn capture_pane() -> Option<Vec<String>> {
    if std::env::var("TMUX_PANE").is_ok() {
        if let Some(rows) = capture_tmux() {
            return Some(rows);
        }
    }
    capture_kitty()
}

/// Куда внедрить дыру, чтобы она (а) попала под меню и (б) стирала НАСТОЯЩИЕ
/// символы, а не хвостовые пробелы.
///
/// Второй пункт — вопрос доверия к стенду: стирать пробелы бессмысленно,
/// расхождения не появится, и «расхождений 0» будет означать не «приложение
/// цело», а «инъекция прошла впустую». Поэтому цель ищется по фактическому
/// содержимому буфера, а результат инъекции проверяется отдельно.
fn inject_target(want: &[String], rect: Rect) -> Option<(usize, usize, usize)> {
    let lo = usize::from(rect.x) + 1;
    let hi = usize::from(rect.x + rect.width).saturating_sub(1);
    for y in (usize::from(rect.y) + 1)..(usize::from(rect.y + rect.height).saturating_sub(1)) {
        let chars: Vec<char> = want.get(y)?.chars().collect();
        let end = hi.min(chars.len());
        if lo >= end {
            continue;
        }
        let last = (lo..end).rev().find(|&i| chars[i] != ' ')?;
        let span = (last - lo + 1).min(18);
        return Some((y, last - span + 1, span));
    }
    None
}

/// Реальная геометрия панели tmux.
///
/// Нужна, чтобы не путать две неразличимые по картинке ситуации: «терминал съел
/// правый край» и «мы рисуем в окно другого размера». Вторая даёт ровно тот же
/// узор — обрезанный хвост, переживающий перезахваты, — и без этой проверки
/// стенд выдаёт за дефект собственную рассинхронизацию размеров (именно так и
/// случилось на первом же прогоне в свежном окне).
fn pane_geometry() -> Option<(u16, u16)> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .arg("display-message")
        .arg("-p")
        .arg("-t")
        .arg(&pane)
        .arg("#{pane_width}x#{pane_height}")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let (w, h) = text.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Сетка панели tmux.
fn capture_tmux() -> Option<Vec<String>> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .args(["capture-pane", "-p", "-t"])
        .arg(&pane)
        // Ни один поток ребёнка не должен видеть наш tty: стенд, который сам
        // пишет в терминал мимо кадра, ловить нечего.
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(normalize(&String::from_utf8_lossy(&output.stdout)))
}

/// Первая колонка, в которой строки разошлись, либо `None`.
fn first_diff(want: &str, got: &str) -> Option<usize> {
    want.chars()
        .zip(got.chars())
        .position(|(a, b)| a != b)
        .or(if want.chars().count() == got.chars().count() {
            None
        } else {
            Some(want.chars().count().min(got.chars().count()))
        })
}

/// Отчёт о расхождении: строки с caret под первой разошедшейся позицией.
///
/// Позиция считается по свёрнутой строке (`want_rows` выбрасывает нулевые
/// скаляры), колонкой терминала её звать нельзя.
fn describe(want: &[String], got: &[String], limit: usize) -> String {
    let mut out = String::new();
    if want.len() != got.len() {
        out.push_str(&format!(
            "  строк: буфер {}, панель {} (панель меньше = кадр уехал за край)\n",
            want.len(),
            got.len()
        ));
    }
    let shown = want
        .iter()
        .zip(got.iter())
        .enumerate()
        .filter(|(_, (w, g))| w != g)
        .take(limit)
        .collect::<Vec<_>>();
    for (y, (w, g)) in shown {
        let col = first_diff(w, g).unwrap_or(0);
        out.push_str(&format!("  строка {y}:\n    want: {w}\n    got : {g}\n"));
        out.push_str(&format!(
            "    {}^ колонка {col}\n",
            " ".repeat(col.min(w.chars().count()))
        ));
    }
    out
}

fn logln(log: &mut std::fs::File, text: &str) {
    let _ = writeln!(log, "{text}");
    let _ = log.flush();
}

/// Сверить экран панели с буфером. `None` — захват не удался (сверять нечем);
/// `Some(true)` — расхождение, `Some(false)` — совпадает.
///
/// Повторные захваты нужны потому, что между записью в pty и разбором пачки
/// tmux-сервером проходит время: свежий кадр ещё может быть не разобран.
/// Настоящая дыра от перезахвата не исчезает — дифф не шлёт то, что
/// `previous`-буфер уже «знает», — поэтому устойчивое расхождение отделено от
/// задержки разбора и только о нём сообщаем.
fn check(
    want: &[String],
    tag: &str,
    frame: usize,
    scroll: usize,
    log: &mut std::fs::File,
) -> Option<bool> {
    let mut got = capture_pane()?;
    let mut retries = 0;
    while got != want && retries < CAPTURE_RETRIES {
        std::thread::sleep(CAPTURE_DELAY);
        retries += 1;
        got = capture_pane()?;
    }
    if got == want {
        return Some(false);
    }
    logln(
        log,
        &format!(
            "кадр {frame} {tag} scroll={scroll} retries={retries}: РАСХОЖДЕНИЕ\n{}",
            describe(want, &got, 5)
        ),
    );
    Some(true)
}

fn main() -> color_eyre::Result<()> {
    let args = Args::parse();
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.log)?;
    let env = ["TERM", "TERM_PROGRAM", "TMUX", "COLORTERM", "XTERM_VERSION"]
        .iter()
        .map(|k| format!("{k}={}", std::env::var(k).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join(" ");
    logln(&mut log, &format!("\n=== запуск {env} ==="));

    let mut app = probe_app(args.messages, args.weird);
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    crossterm::terminal::enable_raw_mode()?;
    let mut caps = TerminalCapabilities::detect()?;
    caps.mouse_capture = true;
    caps.enable_all(&mut stdout)?;
    if args.no_hook {
        logln(
            &mut log,
            "паник-хук НЕ поставлен (--no-hook): трейс поедет в stderr поверх кадра",
        );
    } else {
        xmpp_tui::terminal::install_panic_hook(&caps);
        logln(&mut log, "паник-хук поставлен: трейс фонового потока обязан уйти в журнал");
    }
    let mut term = Terminal::new(CrosstermBackend::new(stdout))?;

    // Пока размеры не сошлись, сравнивать бессмысленно: стенд нарисует шире
    // панели, правый край обрежется, и стенд примет собственную рассинхронизацию
    // за украденный символ.
    let mut sizes_ok = true;
    if let Some((pw, ph)) = pane_geometry() {
        let size = term.size()?;
        logln(
            &mut log,
            &format!("терминал {}×{}, панель {pw}×{ph}", size.width, size.height),
        );
        if (size.width, size.height) != (pw, ph) {
            sizes_ok = false;
            logln(
                &mut log,
                "размеры разошлись до первого кадра: сверка бессмысленна — \
                 правый край пропадает по вине размера окна, а не терминала",
            );
        }
    }

    let max_scroll = app.buffers.active().messages.len().saturating_add(4);
    let mut scroll = 0usize;
    let mut popup = false;
    let mut frame = 0usize;
    let mut broken = 0usize;
    let mut osc_guilty = 0usize;
    let mut selftest_blind = false;
    let interact = args.frames == 0;

    let outcome: color_eyre::Result<()> = (|| {
        loop {
            if !sizes_ok {
                break;
            }
            frame += 1;
            app.buffers.active_mut().set_scroll(scroll.min(max_scroll));
            let mut area = Rect::new(0, 0, 0, 0);
            let mut want: Vec<String> = Vec::new();
            render_with_sync(&caps, &mut term, |f| {
                area = f.area();
                ui(f, &app);
                if popup {
                    overlay(f);
                }
                want = want_rows(f.buffer_mut());
            })?;

            // Стирание МИМО кадра — ровно то, что делают OSC-уведомление и
            // OSC 52, когда попадают между кадрами. Дифф после этого нешлёт
            // ничего: `previous` уже знает символы, которых на экране нет.
            //
            // Диапазон выбирается ВНУТРИ прямоугольника меню (см.
            // [`overlay_rect`]) и стирается пробелами, а не `ESC[K` до конца
            // строки: тогда этим же прогоном проверяется и второе наблюдение
            // пользователя — «отрисовка меню поверх пропавшего возвращает
            // символы». Пока меню открыто, дыра скрыта под ним; когда оно
            // закрывается, дифф обязан перекрасить клетки из `previous` — и
            // если он их перекрасит, расхождение после закрытия исчезнет.
            let mut injected = 0usize;
            if frame == args.inject && args.inject != 0 {
                if let Some(rect) = overlay_rect(area) {
                    match inject_target(&want, rect) {
                        Some((row, col, span)) => {
                            let _ = write!(
                                term.backend_mut(),
                                "\x1b[{};{}H{}",
                                row + 1,
                                col + 1,
                                " ".repeat(span)
                            );
                            let _ = term.backend_mut().flush();
                            injected = span;
                            logln(
                                &mut log,
                                &format!(
                                    "кадр {frame}: стёрто {span} символов в строке {row} \
                                     с колонки {col} — мимо рендера, под будущим меню"
                                ),
                            );
                        }
                        None => logln(
                            &mut log,
                            "САМОПРОВЕРКА: внедрять нечего — под меню только пробелы; \
                             увеличьте --messages или задайте окно пошире",
                        ),
                    }
                }
            }

            // Паника фонового потока — писатель в терминал, которого нет ни в
            // одном нашем модуле: дефолтный хук (или хук `color_eyre`) печатает
            // трейс в stderr, то есть в тот же tty, куда рисуется кадр. `join`
            // возвращает Err — это и есть доказательство, что паника случилась,
            // а не была проглочена стендом.
            if args.panic != 0 && frame == args.panic {
                let joined = std::thread::Builder::new()
                    .name("bg-upload-selftest".to_string())
                    .spawn(|| panic!("стенд: фоновый поток украл хвост строки"))
                    .expect("поток для паники")
                    .join();
                logln(
                    &mut log,
                    &format!(
                        "кадр {frame}: паника фонового потока состоялась ({})",
                        joined.is_err()
                    ),
                );
            }

            let frame_state = check(&want, "кадр", frame, scroll, &mut log);
            // Инъекция обязана быть видимой. Если стёрли настоящие символы, а
            // панель всё ещё равна буферу, стенд слепой — и его «0 расхождений»
            // в остальных прогонах ничего не значат.
            if injected != 0 && frame_state == Some(false) {
                selftest_blind = true;
                logln(
                    &mut log,
                    &format!(
                        "САМОПРОВЕРКА ПРОВАЛЕНА: стёрто {injected} символов в кадре {frame}, \
                         а панель по-прежнему равна буферу — стенд дыру не видит"
                    ),
                );
            }
            if args.dump != 0 && frame == args.dump {
                let got = capture_pane().unwrap_or_default();
                logln(
                    &mut log,
                    &format!(
                        "кадр {frame}: сетки рядом (строки обрезаны справа до последнего непустого)"
                    ),
                );
                for y in 0..want.len().max(got.len()) {
                    let w = want.get(y).map(String::as_str).unwrap_or("<нет строки>");
                    let g = got.get(y).map(String::as_str).unwrap_or("<нет строки>");
                    logln(&mut log, &format!("{y:>3} буфер|{w}"));
                    logln(&mut log, &format!("{y:>3} панель|{g}"));
                }
            }
            match frame_state {
                None => {
                    logln(
                        &mut log,
                        "сверять нечем: нет ни сетки панели tmux (`TMUX_PANE` + \
                         `tmux capture-pane`), ни kitty remote control \
                         (`KITTY_WINDOW_ID` + `allow_remote_control yes`)",
                    );
                    break;
                }
                Some(true) => broken += 1,
                Some(false) => {}
            }

            // Боевые внекадровые записи в терминал: OSC 777 (уведомление о
            // приходящем сообщении) и OSC 52 (правый клик → копировать). Обе
            // пишут в `io::stdout()` мимо кадра — ровно тот класс записей,
            // который оставляет экран не похожим на `previous`-буфер.
            //
            // A/B: если до отправки экран совпадал, а после — разошёлся,
            // виновник доказан самой последовательностью, а не догадкой.
            if args.osc_every != 0 && frame.is_multiple_of(args.osc_every) {
                notify_osc777("xmpp-tui", &format!("[bob@test] incoming {frame}"));
                let _ = copy_via_osc52(&format!("copied text of message {frame}"));
                if frame_state == Some(false)
                    && check(&want, "после OSC 777/52", frame, scroll, &mut log) == Some(true)
                {
                    osc_guilty += 1;
                }
            }

            // Настоящее контекстное меню поверх строк чата — та самая
            // перерисовка, после которой пользователь видит возврат символов.
            if args.menu_every != 0 && frame.is_multiple_of(args.menu_every) {
                if app.context_menu.visible {
                    app.context_menu.visible = false;
                } else {
                    show_context_menu(area.width / 2, area.height / 2, &mut app, area);
                }
            }

            // Живой трафик:Buffer растёт во время прокрутки, в поле ввода
            // печатают — окно и `cut` пересчитываются между кадрами.
            if args.churn_every != 0 && frame.is_multiple_of(args.churn_every) {
                app.buffers.active_mut().push(format!(
                    "[2026-01-01 00:{:02}:00] <bob@test> live message {frame} with several ordinary ascii words and a tail {frame}end",
                    frame % 60
                ));
                let _ = app.input.insert_str("q");
            }

            if interact {
                if !event::poll(Duration::from_millis(80))? {
                    continue;
                }
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                        KeyCode::Char('q') | KeyCode::Esc => break,
                        KeyCode::Char('p') => popup = !popup,
                        KeyCode::Char('c') => {
                            let _ = term.clear();
                        }
                        KeyCode::Down | KeyCode::Char('j') => scroll += 1,
                        KeyCode::Up | KeyCode::Char('k') => scroll = scroll.saturating_sub(1),
                        KeyCode::PageDown => scroll += 8,
                        KeyCode::PageUp => scroll = scroll.saturating_sub(8),
                        _ => {}
                    },
                    Event::Mouse(m) => match m.kind {
                        MouseEventKind::ScrollDown => scroll += 3,
                        MouseEventKind::ScrollUp => scroll = scroll.saturating_sub(3),
                        _ => {}
                    },
                    _ => {}
                }
            } else {
                if frame % 7 == 3 {
                    popup = !popup;
                }
                scroll = if frame.is_multiple_of(2) {
                    scroll + 1
                } else {
                    scroll.saturating_sub(2)
                };
                std::thread::sleep(Duration::from_millis(40));
                if frame >= args.frames {
                    break;
                }
            }
        }
        Ok(())
    })();

    let stdout = term.backend_mut();
    let _ = caps.disable_all(stdout);
    let _ = stdout.flush();
    let _ = execute!(stdout, LeaveAlternateScreen);
    crossterm::terminal::disable_raw_mode()?;

    logln(
        &mut log,
        &format!(
            "кадров {frame}, расхождений {broken}, из них после боевого OSC: {osc_guilty}{}\n\
             (ожидаемо: с --inject N расхождений будет не меньше одного — это и есть \
             доказательство, что стенд дыру видит; боятся нулей при --inject 0){} — отчёт в {}",
            args.inject,
            if selftest_blind {
                " + САМОПРОВЕРКА ПРОВАЛЕНА: стенд дыру НЕ видит"
            } else {
                ""
            },
            args.log.display()
        ),
    );
    eprintln!(
        "кадров {frame}, расхождений {broken}, после боевого OSC: {osc_guilty}{}; подробное в {}",
        if selftest_blind {
            ", САМОПРОВЕРКА ПРОВАЛЕНА (стенд слеп)"
        } else {
            ""
        },
        args.log.display()
    );
    outcome
}

/// Прямоугольник всплывающего меню поверх ПРАВОГО края строк чата.
///
/// Общая геометрия для рендера и для инъекции: дыра обязана лежать ровно под
/// меню, иначе наблюдение «меню чинит строку» проверить невозможно.
fn overlay_rect(area: Rect) -> Option<Rect> {
    if area.width < 40 || area.height < 12 {
        return None;
    }
    let (w, h) = (22u16.min(area.width / 2), 6u16.min(area.height / 2));
    Some(Rect::new(
        area.right().saturating_sub(w + 2),
        area.height / 2,
        w,
        h,
    ))
}

/// Всплывающее меню поверх строк чата — та самая перерисовка, после которой,
/// по наблюдениям, съеденные символы возвращаются.
fn overlay(f: &mut ratatui::Frame) {
    let Some(rect) = overlay_rect(f.area()) else {
        return;
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .title(" Copy / Quote "),
        rect,
    );
}
