//! Автономная симуляция боевого цикла рисования: корпус × возмущения × оракул.
//!
//! Задача — без оператора прогнать всё, что способно испортить кадр, и
//! проверять ЦЕЛОСТНОСТЬ ЭКРАНА каждый кадр. От [`tail-eater`] этот стенд
//! отличается тремя вещами:
//!
//! * текст берётся из [`xmpp_tui::corpus`] и подаётся через БОЕВОЙ путь
//!   сообщения (`XmppEvent::RoomMessage` / `OwnMessage`), а не прямо в буфер:
//!   проверяются и форматирование строки, и перенос, и прокрутка;
//! * три независимых оракула на кадр:
//!   1. `diff` — буфер ratatui против сетки терминала ([`screen_check`]);
//!   2. `marker` — хвостовой маркер кейса обязан дожить до сетки: это ровно
//!      симптом пользователя, измеренный напрямую по терминалу, а не по
//!      буферу (буфер при съеденном хвосте как раз целый). Находкой считается
//!      только «маркер есть в НАШЕМ кадре, а на сетке его нет»: если строка
//!      не попала в окно (при `body-last` маркер живёт в первой строке
//!      сообщения, а окно показывает хвост) — это прокрутка, а не кража.
//!      Такие кадры считаются в `hidden` и находками не являются;
//!   3. `unstable` — повторный рендер без изменений не имеет права менять
//!      сетку: изменился — значит кадр зависит не от состояния приложения;
//! * каждый кадр пишется в machine-readable отчёт, а код выхода ненулевой,
//!   если найдено хоть что-то: прогон обязан сам отвечать «виноват или нет».
//!
//! Запуск (в отдельном окне tmux, stderr НЕ перенаправлять — иначе трейс
//! паники не дойдёт до панели и проверка паник-хука потеряет смысл):
//!
//! ```text
//! cargo run --release --bin render-sim -- --pane %24 --frames 400 \
//!     --log /run/user/1000/taileater/sim.log \
//!     --report /run/user/1000/taileater/sim.jsonl
//! ```
//!
//! Оговорка та же, что у `tail-eater`: tmux — промежуточный эмулятор и
//! показывает СВОЮ сетку. Для настоящего экрана kitty нужен
//! `allow_remote_control yes`.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{MouseEvent, MouseEventKind};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::Rect;
use ratatui::Terminal;
use xmpp_parsers::jid::Jid;

use xmpp_tui::app::App;
use xmpp_tui::config::UiConfig;
use xmpp_tui::terminal::{notify_osc777, render_with_sync, TerminalCapabilities};
use xmpp_tui::theme::Theme;
use xmpp_tui::xmpp::XmppEvent;
use xmpp_tui::{corpus, screen_check, ui};

/// Сколько раз перезахватить панель, прежде чем признать расхождение
/// устойчивым: между записью в pty и разбором пачки tmux-сервером проходит
/// время, а настоящая дыра от перезахвата не исчезает.
const CAPTURE_RETRIES: usize = 8;
const CAPTURE_DELAY: Duration = Duration::from_millis(15);

struct Args {
    pane: Option<String>,
    frames: usize,
    groups: Vec<String>,
    history: usize,
    frame_delay: Duration,
    scroll_every: usize,
    menu_every: usize,
    churn_every: usize,
    notify_every: usize,
    panic_every: usize,
    /// Раз в N кадров стирать хвост строки МИМО кадра и требовать, чтобы
    /// оракул это поймал: «0 находок» от слепого стенда не значит ничего.
    inject_every: usize,
    resize_every: usize,
    double_every: usize,
    widths: Vec<u16>,
    log: PathBuf,
    report: PathBuf,
    /// Куда дублировать КАЖДЫЙ байт, уехавший в терминал. Пусто — выключено.
    /// Нужен ровно для одного: находку разбирать по фактическому потоку, а не
    /// по догадкам о том, что туда должен был положить дифф кадров.
    tap: PathBuf,
    /// Исцелять ли находку на месте полным кадром: `clear` + перерисовка +
    /// повторный захват. Ответ на единственный вопрос: съел символ кэш диффа
    /// (тогда полный кадр лечит) или терминал напечатал его не туда (тогда не
    /// лечит ничто).
    selfheal: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            pane: None,
            frames: 400,
            groups: Vec::new(),
            history: 24,
            frame_delay: Duration::from_millis(120),
            scroll_every: 29,
            menu_every: 31,
            churn_every: 17,
            notify_every: 41,
            panic_every: 43,
            inject_every: 53,
            resize_every: 37,
            double_every: 7,
            widths: vec![200, 120, 88, 256, 66],
            log: PathBuf::from("/tmp/render-sim.log"),
            report: PathBuf::from("/tmp/render-sim.jsonl"),
            tap: PathBuf::new(),
            selfheal: false,
        }
    }
}

/// Все флаги берут ровно одно значение: в `--flag=value` оно берётся из
/// строки, иначе — из следующего аргумента. Голый флаг, за которым сразу
/// идёт другой флаг, значением не снабжается вовсе: иначе `--selfheal
/// --frames=9` означало «selfheal = --frames=9», и `--frames` исчезал.
fn parse_args() -> Args {
    parse_from(std::env::args().collect())
}

fn parse_from(argv: Vec<String>) -> Args {
    let mut out = Args::default();
    let mut i = 1;
    while i < argv.len() {
        let (flag, value) = match argv[i].split_once('=') {
            Some((f, v)) => (f.to_string(), v.to_string()),
            None => {
                if argv.get(i + 1).map_or(true, |v| v.starts_with("--")) {
                    (argv[i].clone(), "1".to_string())
                } else {
                    i += 1;
                    (argv[i - 1].clone(), argv[i].clone())
                }
            }
        };
        let number = |flag: &str| -> usize {
            value
                .parse()
                .unwrap_or_else(|_| panic!("{flag} ждёт число, получено {value:?}"))
        };
        match flag.as_str() {
            "--pane" => {
                out.pane = (!value.is_empty()).then_some(value);
            }
            "--frames" => {
                out.frames = number("--frames");
            }
            "--groups" => {
                out.groups = value
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--history" => {
                out.history = number("--history");
            }
            "--frame-delay" => {
                out.frame_delay = Duration::from_millis(number("--frame-delay") as u64);
            }
            "--scroll-every" => {
                out.scroll_every = number("--scroll-every");
            }
            "--menu-every" => {
                out.menu_every = number("--menu-every");
            }
            "--churn-every" => {
                out.churn_every = number("--churn-every");
            }
            "--notify-every" => {
                out.notify_every = number("--notify-every");
            }
            "--panic-every" => {
                out.panic_every = number("--panic-every");
            }
            "--inject-every" => {
                out.inject_every = number("--inject-every");
            }
            "--resize-every" => {
                out.resize_every = number("--resize-every");
            }
            "--double-every" => {
                out.double_every = number("--double-every");
            }
            "--widths" => {
                out.widths = value
                    .split(',')
                    .filter_map(|s| s.trim().parse().ok())
                    .collect();
            }
            "--log" => out.log = PathBuf::from(value),
            "--report" => out.report = PathBuf::from(value),
            "--tap" => out.tap = PathBuf::from(value),
            "--selfheal" => {
                // Разрешающий список, а не «всё, кроме false»: `--selfheal=0`
                // обязан выключать, а сравнение со строкой `"false"` включал
                // самоисцеление от нуля — и стенд «без вмешательства» делал
                // clear() на каждой находке.
                out.selfheal = matches!(value.as_str(), "1" | "true" | "on");
            }
            other => panic!("неизвестный аргумент {other}"),
        };
        i += 1;
    }
    out
}

/// Пишет в терминал и одновременно копирует каждый байт в файл.
///
/// Нужен, чтобы находку разбирать по фактическому потоку: «в буфере есть, а
/// на сетке нет» не отличает случай, когда дифф ячейку не послал, от случая,
/// когда послал, но не туда. Позиция — в `Arc`, потому что до `writer()`
/// бэкенда ratatui снаружи не дотянуться.
struct Tap {
    sink: io::Stdout,
    file: Option<std::fs::File>,
    pos: Arc<AtomicUsize>,
}

impl Write for Tap {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.sink.write(buf)?;
        if let Some(file) = self.file.as_mut() {
            file.write_all(&buf[..n])?;
        }
        self.pos.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()?;
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;
    let args = parse_args();
    if let Some(pane) = &args.pane {
        // Задаём панель ЯВНО: стенд запускается в новом окне tmux, а `TMUX_PANE`
        // там уже стоит — но не тот, который мы собираемся ресайзить.
        std::env::set_var("TMUX_PANE", pane);
    }
    let findings = run(args)?;
    if findings > 0 {
        println!("НАХОДКИ: {findings}");
        std::process::exit(1);
    }
    println!("находок нет");
    Ok(())
}

/// Счётчик находок по типам.
#[derive(Default)]
struct Tally {
    diff: usize,
    marker: usize,
    unstable: usize,
    /// Находки, где полный кадр вернул экран в соответствие буферу: клетку
    /// съел кэш диффа, а не терминал.
    healed: usize,
    /// Сколько находок вообще проверили исцелением (`--selfheal`).
    heal_tried: usize,
    /// Провалы самопроверки: оракул не увидел заведомо сделанную дыру.
    blind: usize,
    /// Находки, снятые с прокрученной назад панели: там сравнивали историю, а
    /// не кадр, — то есть доказательства в них нет.
    blinded_grid: usize,
    /// Кадры, где маркера нет и в нашем кадре: строка не попала в окно. Это
    /// прокрутка, а не потерянный символ, — находкой не считается.
    hidden: usize,
    per_group: std::collections::BTreeMap<String, usize>,
}

impl Tally {
    fn total(&self) -> usize {
        self.diff + self.marker + self.unstable + self.blind
    }
}

fn run(args: Args) -> color_eyre::Result<usize> {
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&args.log)?;
    let mut report = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&args.report)?;
    let env = ["TERM", "TERM_PROGRAM", "TMUX", "COLORTERM"]
        .iter()
        .map(|k| format!("{k}={}", std::env::var(k).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join(" ");
    logln(&mut log, &format!("=== запуск {env} args.frames={} ===", args.frames));

    let mut cases = corpus::cases();
    if !args.groups.is_empty() {
        cases.retain(|c| args.groups.iter().any(|g| g == c.group));
    }
    if cases.is_empty() {
        color_eyre::eyre::bail!("корпус пуст — такие классы не найдены: {:?}", args.groups);
    }
    logln(&mut log, &format!("кейсов в прогоне: {}", cases.len()));

    let mut app = probe_app(args.history);
    let idx_chat = app.buffers.find_by_jid("alice@example.org").unwrap_or(0);
    let idx_room = app.buffers.get_or_create_muc("corpus@conf.example.org");

    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    enable_raw_mode()?;
    let mut caps = TerminalCapabilities::detect()?;
    caps.mouse_capture = true;
    caps.enable_all(&mut stdout)?;
    xmpp_tui::terminal::install_panic_hook(&caps);
    logln(&mut log, "паник-хук поставлен");

    let tap_pos = Arc::new(AtomicUsize::new(0));
    let tap_file = (!args.tap.as_os_str().is_empty())
        .then(|| {
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&args.tap)
        })
        .transpose()?;
    let mut term = Terminal::new(CrosstermBackend::new(Tap {
        sink: io::stdout(),
        file: tap_file,
        pos: Arc::clone(&tap_pos),
    }))?;

    // Пока размеры терминала и панели не сошлись, сверка врёт: мы нарисуем
    // шире панели, правый край обрежется, и стенд примет собственную
    // рассинхронизацию за украденный символ.
    let Some((pane_w, pane_h)) = screen_check::pane_geometry() else {
        restore(&mut stdout, &caps);
        color_eyre::eyre::bail!("нет геометрии панели tmux — сверять нечем");
    };
    let size = term.size()?;
    logln(
        &mut log,
        &format!("терминал {size:?}, панель {pane_w}×{pane_h}"),
    );
    if (size.width, size.height) != (pane_w, pane_h) {
        restore(&mut stdout, &caps);
        color_eyre::eyre::bail!("размеры разошлись до первого кадра: сверка бессмысленна");
    }
    let window = pane_window();

    let alice = Jid::from_str("alice@example.org").expect("голый JID разбирается");
    let room = "corpus@conf.example.org".to_string();
    let mut tally = Tally::default();
    let mut resizes = 0usize;
    let mut injections = 0usize;
    // Поймана ли ЗАВЕДОМАЯ дыра (см. --inject-every). Без этого «0 находок»
    // — не результат, а признак слепого стенда.
    let mut selftest_caught = false;

    for frame in 1..=args.frames {
        // 0. Размер панели — источник истины: настоящий цикл перестраивается
        //    по SIGWINCH, и стенд обязан делать то же самое ДО кадра. Иначе он
        //    сам рисует не в тот размер и подписывает собственную
        //    рассинхронизацию классом корпуса.
        if let Some((w, h)) = screen_check::pane_geometry() {
            let now = term.size()?;
            if (now.width, now.height) != (w, h) {
                term.resize(Rect::new(0, 0, w, h))?;
                logln(
                    &mut log,
                    &format!(
                        "кадр {frame}: панель {w}×{h}, терминал был {}×{} — перестроились",
                        now.width, now.height
                    ),
                );
            }
        }

        let case = &cases[(frame - 1) % cases.len()];
        let order = if frame % 2 == 0 { "body-last" } else { "body-first" };
        let to_room = frame % 2 == 0;
        let marker = corpus::tail_marker(frame);
        let body = match order {
            "body-last" => format!(
                "{:02} [{}/{}] {} {}",
                frame % 100,
                case.group,
                case.name,
                case.body,
                marker
            ),
            _ => format!(
                "{:02} [{}/{}] {} {}",
                frame % 100,
                case.group,
                case.name,
                marker,
                case.body
            ),
        };

        // 1. Сообщение идёт по боевому пути: событие → буфер → рендер.
        if to_room {
            app.handle_xmpp_event(XmppEvent::RoomMessage {
                room: room.clone(),
                nick: "nick".into(),
                body,
                stamp: None,
            });
            app.activate_buffer(idx_room);
        } else {
            app.handle_xmpp_event(XmppEvent::OwnMessage {
                peer: alice.clone(),
                body,
                stamp: None,
            });
            app.activate_buffer(idx_chat);
        }

        // 2. Возмущения — всё, что трогает экран или состояние прокрутки.
        let mut perturbation = "none";
        if args.churn_every != 0 && frame % args.churn_every == 0 {
            perturbation = "churn";
            churn(&mut app, &room, &alice, frame);
        }
        if args.notify_every != 0 && frame % args.notify_every == 0 {
            perturbation = "notify";
            notify_osc777("xmpp-tui", &format!("кадр {frame} \u{65e5}\u{1f600}"));
            ui::copy_to_clipboard(&format!("буфер кадра {frame} \u{65e5}\u{8a9e}"));
        }
        if args.menu_every != 0 && frame % args.menu_every == 0 {
            perturbation = "menu";
            let (mx, my) = (80, 12);
            if app.context_menu.visible {
                app.context_menu.visible = false;
            } else {
                show_context_menu(&mut app, mx, my, &mut term);
            }
        }
        if args.scroll_every != 0 && frame % args.scroll_every == 0 {
            perturbation = "scroll";
            wheel(&mut app, 5, true);
            wheel(&mut app, 2, false);
        }
        if args.resize_every != 0 && frame % args.resize_every == 0 && window.is_some() {
            perturbation = "resize";
            let w = args.widths[(frame / args.resize_every) % args.widths.len()];
            if resize_window(&window, w) {
                resizes += 1;
                std::thread::sleep(Duration::from_millis(80));
                // Перестраиваемся СРАЗУ же: кадр обязан рисоваться уже в новый
                // размер, иначе правый край обрежется и находка будет ложной.
                // tmux может притиснуть ширину — берём фактическую.
                if let Some((nw, nh)) = screen_check::pane_geometry() {
                    term.resize(Rect::new(0, 0, nw, nh))?;
                    logln(&mut log, &format!("кадр {frame}: панель стала {nw}×{nh}"));
                }
            }
        }
        if args.panic_every != 0 && frame % args.panic_every == 0 {
            perturbation = "panic";
            let joined = std::thread::Builder::new()
                .name("bg-sim-selftest".into())
                .spawn(|| panic!("стенд: фоновый поток хотел украсть хвост строки"))
                .map(|h| h.join().is_err())
                .unwrap_or(false);
            logln(&mut log, &format!("кадр {frame}: паника фонового потока ({joined})"));
        }

        // 3. Кадр — тем же путём, что в бою (синхронизация + OSC 777).
        let mut want: Vec<String> = Vec::new();
        let mut odd: Vec<(u16, u16, String, u16)> = Vec::new();
        let mut area = Rect::new(0, 0, 0, 0);
        let tap_start = tap_pos.load(Ordering::Relaxed);
        render_with_sync(&caps, &mut term, |f| {
            area = f.area();
            ui::ui(f, &app);
            let buf = f.buffer_mut();
            want = screen_check::want_rows(buf);
            odd = odd_cells(buf);
        })?;
        trim_empty_tail(&mut want);
        let tap_end = tap_pos.load(Ordering::Relaxed);

        // 4. Самопроверка: стереть хвост реальной строки МИМО кадра — ровно
        //    симптом пользователя, воспроизведённый руками стенда. Оракул
        //    обязан это увидеть: иначе его «всё чисто» в остальных кадрах
        //    ничего не значит (см. [`Args::inject_every`]).
        let mut erased: Option<Erased> = None;
        if args.inject_every != 0 && frame % args.inject_every == 0 {
            erased = erase_tail(&mut term, &want, area.width);
            match &erased {
                Some(e) => logln(
                    &mut log,
                    &format!(
                        "кадр {frame}: САМОПРОВЕРКА — стёрто {} символов в строке {} с колонки {} \
                         (мимо рендера): {:?}",
                        e.text.chars().count(),
                        e.row,
                        e.col,
                        e.text
                    ),
                ),
                None => logln(&mut log, &format!("кадр {frame}: самопроверка — стирать нечего")),
            }
        }

        // 5. Оракулы.
        std::thread::sleep(args.frame_delay);
        let Some(got) = capture_until_stable(&want) else {
            restore(&mut stdout, &caps);
            color_eyre::eyre::bail!("захват экрана недоступен — сверять нечем");
        };
        let diff = mismatches(&want, &got);
        // Прокрученный назад экран и copy-mode показывают ИСТОРИЮ, а не кадр,
        // который мы напечатали: любое расхождение на таком захвате — ложь
        // стенда, а не продукт. Без этого разделения стенд орёт на собственный
        // оракул (см. [`screen_check::pane_view`]).
        let view = screen_check::pane_view();
        let idx = if to_room { idx_room } else { idx_chat };
        let at_bottom = !app.buffers.buffers[idx].scrolled_back();
        let visible = at_bottom && !app.context_menu.visible && (area.width, area.height) == (pane_w, pane_h);
        // Разделение «украли» и «не показали». Маркера может не быть на сетке
        // по двум причинам: если его нет и в отрисованных строках — строка не
        // попала в окно (законная прокрутка); если в отрисованных он есть, а
        // на сетке нет — вот это и есть съеденный хвост.
        let drawn = flatten(&want).contains(&marker);
        let marker_found = flatten(&got).contains(&marker);

        if let Some(e) = &erased {
            injections += 1;
            let caught = diff != 0 || (drawn && !marker_found);
            if caught {
                selftest_caught = true;
                logln(
                    &mut log,
                    &format!("кадр {frame}: САМОПРОВЕРКА поймана (diff {diff}, маркер {marker_found})"),
                );
            } else {
                tally.blind += 1;
                logln(
                    &mut log,
                    &format!(
                        ">>> САМОПРОВЕРКА ПРОВАЛЕНА: кадр {frame} стёрто {} символов в строке {}, \
                         а панель по-прежнему равна буферу — стенд слеп и его нули ничего не значат",
                        e.text.chars().count(),
                        e.row
                    ),
                );
            }
            // Экран обязан вернуться к `want`, иначе следующий кадр получит уже
            // настоящую находку, подписанную чужим классом корпуса.
            restore_span(&mut term, e);
        } else if view.is_some_and(|v| v.blinded()) {
            tally.blinded_grid += 1;
            logln(
                &mut log,
                &format!(
                    "кадр {frame}: панель показывает историю ({}), сверка бессмысленна",
                    view_text(view)
                ),
            );
        } else {
            if diff != 0 {
                tally.diff += 1;
                *tally.per_group.entry(case.group.to_string()).or_insert(0) += 1;
                logln(
                    &mut log,
                    &format!(
                        ">>> НАХОДКА diff: кадр {} класс {}/{} порядок {} возмущение {perturbation}\n{}",
                        frame,
                        case.group,
                        case.name,
                        order,
                        screen_check::describe(&want, &got, 3)
                    ),
                );
                let row = first_diff_row(&want, &got);
                logln(
                    &mut log,
                    &format!(
                        "    строка {row}: подозрительные ячейки буфера: {}",
                        odd_row(&odd, row)
                    ),
                );
                logln(
                    &mut log,
                    &format!("    клетки: {}", diff_cells(&want[row], &got[row])),
                );
                // Диапазон байтов кадра в тапе позволяет докопаться до причинного
                // уже по потоку: видно, уехала ли ячейка вообще.
                logln(
                    &mut log,
                    &format!(
                        "    панель: {}; поток кадра — байты {tap_start}..{tap_end} в {}",
                        view_text(view),
                        args.tap.display(),
                    ),
                );
                if args.selfheal {
                    // Единственный способ отличить «клетку съел кэш диффа» от
                    // «терминал напечатал её не туда» — сбросить `previous` и
                    // отдать кадр целиком: первое лечится полным кадром, второе
                    // не лечится ничем.
                    term.clear()?;
                    render_with_sync(&caps, &mut term, |f| ui::ui(f, &app))?;
                    std::thread::sleep(args.frame_delay);
                    let healed = capture_until_stable(&want);
                    let left = healed.as_ref().map_or(usize::MAX, |back| mismatches(&want, back));
                    tally.heal_tried += 1;
                    tally.healed += usize::from(left == 0);
                    logln(
                        &mut log,
                        &format!(
                            "    исцеление полным кадром: осталось {left} расхождений{}",
                            match &healed {
                                Some(back) if left != 0 =>
                                    format!("\n{}", screen_check::describe(&want, back, 1)),
                                _ => String::new(),
                            }
                        ),
                    );
                }
            }
            if visible && !drawn {
                tally.hidden += 1;
            }
            if visible && drawn && !marker_found {
                tally.marker += 1;
                *tally.per_group.entry(case.group.to_string()).or_insert(0) += 1;
                logln(
                    &mut log,
                    &format!(
                        ">>> НАХОДКА marker: кадр {} класс {}/{} порядок {} возмущение {perturbation}: \
                         маркер {marker} отрисован, но не найден в сетке терминала\n{}",
                        frame,
                        case.group,
                        case.name,
                        order,
                        screen_check::describe(&want, &got, 3)
                    ),
                );
            }
        }
        if args.double_every != 0
            && frame % args.double_every == 0
            && visible
            && diff == 0
            && erased.is_none()
        {
            let mut again: Vec<String> = Vec::new();
            render_with_sync(&caps, &mut term, |f| {
                ui::ui(f, &app);
                again = screen_check::want_rows(f.buffer_mut());
            })?;
            std::thread::sleep(args.frame_delay);
            if let Some(got2) = screen_check::capture_screen() {
                if got2 != got {
                    tally.unstable += 1;
                    *tally.per_group.entry(case.group.to_string()).or_insert(0) += 1;
                    logln(
                        &mut log,
                        &format!(
                            ">>> НАХОДКА unstable: кадр {} класс {}/{} — повторный рендер без \
                             изменений изменил сетку (возмущение {perturbation})\n{}",
                            frame,
                            case.group,
                            case.name,
                            screen_check::describe(&got, &got2, 3)
                        ),
                    );
                }
            }
        }

        report_line(
            &mut report,
            &format!(
                "{{\"frame\":{},\"group\":\"{}\",\"case\":\"{}\",\"order\":\"{}\",\"perturbation\":\"{}\",\"width\":{},\"diff\":{},\"marker\":{},\"visible\":{},\"drawn\":{},\"selftest\":{}}}",
                frame,
                case.group,
                case.name,
                order,
                perturbation,
                area.width,
                diff,
                marker_found,
                visible,
                drawn,
                erased.is_some()
            ),
        );
    }

    if let Some(w) = window {
        resize_window(&Some(w), pane_w);
    }
    restore(&mut stdout, &caps);

    // Ни одной удавшейся инъекции — значит самопроверка не состоялась и
    // прогон не может утверждать, что он что-то видит.
    if injections == 0 && args.inject_every != 0 {
        tally.blind += 1;
        logln(
            &mut log,
            ">>> САМОПРОВЕРКА НЕ СОСТОЯЛАСЬ: за весь прогон не удалось ничего стереть — \
             оракул не доказал, что видит дыру",
        );
    }
    logln(
        &mut log,
        &format!(
            "=== итог: кадров {}, diff {}, marker {}, unstable {}, скрыто прокруткой {}, \
             кадров с историей на экране {}, самопроверок {} (поймана: {}), \
             провалов самопроверки {}, ресайзов {}, исцелено полным кадром {}/{} ===",
            args.frames,
            tally.diff,
            tally.marker,
            tally.unstable,
            tally.hidden,
            tally.blinded_grid,
            injections,
            selftest_caught,
            tally.blind,
            resizes,
            tally.healed,
            tally.heal_tried
        ),
    );
    for (group, bad) in &tally.per_group {
        logln(&mut log, &format!("  класс {group}: находок {bad}"));
    }
    report_line(
        &mut report,
        &format!(
            "{{\"summary\":true,\"frames\":{},\"diff\":{},\"marker\":{},\"hidden\":{},\"blinded_grid\":{},\"unstable\":{},\"blind\":{},\"selftests\":{},\"selftest_caught\":{},\"resizes\":{}}}",
            args.frames,
            tally.diff,
            tally.marker,
            tally.hidden,
            tally.blinded_grid,
            tally.unstable,
            tally.blind,
            injections,
            selftest_caught,
            resizes
        ),
    );
    let _ = log.flush();
    let _ = report.flush();
    Ok(tally.total())
}

/// Стартовая история: буферы не должны быть пустыми — прокрутка и перенос
/// интересны только на непустом буфере.
fn probe_app(history: usize) -> App {
    let mut app = App::new(
        "corpus@example.org".into(),
        None,
        UiConfig::default(),
        Theme::edge(),
        false,
        None,
    );
    let idx = app.buffers.get_or_create_chat("alice@example.org");
    for i in 0..history {
        app.buffers.buffers[idx].push(format!(
            "[2026-01-{:02} 0{:02}:00:00] <alice@test> предыстория симуляции, достаточно длинная, \
             чтобы перенос резал строку в разных колонках, номер {i} и хвост {i}tail0end",
            i % 28 + 1,
            i % 24
        ));
    }
    app
}

/// Приток участников, тема, набор текста, квитанции — всё, что меняет строки
/// статуса и список вкладок во время кадра.
fn churn(app: &mut App, room: &str, alice: &Jid, frame: usize) {
    for n in 0..3 {
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: room.into(),
            nick: format!("gUEST{n}"),
            available: frame % 2 == 0,
            jid: None,
            affiliation: None,
            role: None,
            show: Some("away".into()),
        });
    }
    app.handle_xmpp_event(XmppEvent::RoomTopic {
        room: room.into(),
        nick: "nick".into(),
        topic: format!("тема {frame} \u{65e5}\u{1f600} \u{43f}\u{440}\u{438}\u{432}\u{435}"),
    });
    app.handle_xmpp_event(XmppEvent::ChatState {
        from: alice.clone(),
        state: "composing".into(),
    });
    app.handle_xmpp_event(XmppEvent::MessageReceipt {
        id: format!("r{frame}"),
        from: alice.clone(),
    });
}

/// Колесо мыши — боевой путь прокрутки.
fn wheel(app: &mut App, ticks: usize, up: bool) {
    let kind = if up {
        MouseEventKind::ScrollUp
    } else {
        MouseEventKind::ScrollDown
    };
    for _ in 0..ticks {
        ui::handle_mouse(
            MouseEvent {
                kind,
                column: 60,
                row: 10,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            app,
            Rect::new(0, 0, 200, 28),
        );
    }
}

/// Правый клик: меню открывается тем же кодом, что в бою.
fn show_context_menu(app: &mut App, x: u16, y: u16, term: &mut Terminal<CrosstermBackend<Tap>>) {
    let area = term.get_frame().area();
    ui::show_context_menu(x, y, app, area);
    ui::handle_context_menu_click(
        MouseEvent {
            kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
            column: x + 2,
            row: y + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        },
        app,
        area,
    );
}

/// Ячейки, в которых больше одной кодовой точки либо ширина не 1.
///
/// Именно они решают, сойдётесь ли вы с терминалом по колонкам: `unicode-width`
/// и эмулятор расходятся на вариационных селекторах и эмодзи-презентации, а
/// платой за расхождение становится съехавший остаток строки.
///
/// Ширина берётся у клетки, а не у символа: `ForcedWidth` — это и есть место,
/// где наша терминальная ширина расходится с `unicode-width`, давить её в
/// дампе означало бы врать про собственную модель ровно в спорных клетках.
fn odd_cells(buf: &Buffer) -> Vec<(u16, u16, String, u16)> {
    let mut out = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            let width = cell.cell_width().max(1);
            if width != 1 || cell.symbol().chars().count() > 1 {
                out.push((x, y, cell.symbol().to_string(), width));
            }
        }
    }
    out
}

/// Подозрительные ячейки строки — экранированные, с колонкой и шириной.
fn odd_row(odd: &[(u16, u16, String, u16)], row: usize) -> String {
    let cells: Vec<String> = odd
        .iter()
        .filter(|(_, y, _, _)| *y as usize == row)
        .map(|(x, _, sym, w)| format!("x{x} {:?}={w}", sym.escape_debug().to_string()))
        .collect();
    if cells.is_empty() {
        "нет (односимвольные узкие ячейки)".to_string()
    } else {
        cells.join(", ")
    }
}

/// Первая строка, в которой сетки разошлись.
fn first_diff_row(want: &[String], got: &[String]) -> usize {
    want.iter()
        .zip(got.iter())
        .position(|(w, g)| w != g)
        .unwrap_or(usize::MAX)
}

/// Расходящиеся клетки строки: колонка, клетка буфера, клетка панели.
///
/// Разбор посимвольный и колоночный: широкая клетка сдвигает счётчик на 2,
/// поэтому «сдвиг на клетку» виден как расхождение именно в колодце, а не в
/// индексе символа. До шести позиций — дальше обычно тот же сдвиг.
fn diff_cells(want: &str, got: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut wch = want.chars().peekable();
    let mut gch = got.chars().peekable();
    let mut col = 0u32;
    while wch.peek().is_some() || gch.peek().is_some() {
        let (Some(w), Some(g)) = (wch.peek().copied(), gch.peek().copied()) else {
            let rest = if wch.peek().is_some() {
                format!("c{col} want={:?} got=∅", wch.collect::<String>().escape_debug().to_string())
            } else {
                format!("c{col} want=∅ got={:?}", gch.collect::<String>().escape_debug().to_string())
            };
            out.push(rest);
            break;
        };
        if w != g {
            out.push(format!(
                "c{col} {:?}≠{:?}",
                w.escape_debug().to_string(),
                g.escape_debug().to_string()
            ));
            if out.len() >= 6 {
                break;
            }
        }
        col += unicode_width::UnicodeWidthChar::width(w).unwrap_or(0) as u32;
        wch.next();
        gch.next();
    }
    if out.is_empty() {
        "расхождение только в длине строк".to_string()
    } else {
        out.join(", ")
    }
}

/// Хвост пустых строк в буфере: `capture-pane` их не отдаёт (см.
/// [`screen_check::normalize`]), и без этой обрезки сравнивались бы сетки
/// разной длины там, где ничего не разошлось.
fn trim_empty_tail(rows: &mut Vec<String>) {
    while rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
}

/// Что именно стёрто, чтобы вернуть на место.
struct Erased {
    row: u16,
    col: u16,
    text: String,
}

/// Длина стирания в символах.
const ERASE_LEN: usize = 4;

/// Сколько ячеек занимает строка (широкий символ — две).
fn cell_width_of(text: &str) -> u16 {
    let mut width = 0u16;
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let s = &rest[..ch.len_utf8()];
        width += s.cell_width().max(1);
        rest = &rest[ch.len_utf8()..];
    }
    width
}

/// Колонока ячейки, с которой начинается `n`-й символ строки.
///
/// Экран адресуется ячейками, а не символами: без этого шага стирание уехало
/// бы в середину широкого символа, а это уже другой дефект.
fn cell_col(row: &str, n: usize) -> u16 {
    cell_width_of(&row.chars().take(n).collect::<String>())
}

/// Стирает хвост последней пригодной строки пробелами — МИМО рендера.
///
/// Это модель симптома, сделанная руками стенда: дифф после такого не шлёт
/// ничего, потому что `previous`-буфер по-прежнему уверен в стёртых символах.
/// Строка берётся снизу (последние нарисованные сообщения — то, что видно при
/// скролле) и не доходя правого края: стирание в последнюю колонку задело бы
/// pending-wrap, и следующий кадр получил бы пересыл вместо дыры.
fn erase_tail(
    term: &mut Terminal<CrosstermBackend<Tap>>,
    want: &[String],
    screen_w: u16,
) -> Option<Erased> {
    let row = (0..want.len()).rev().find(|&y| {
        want[y].chars().count() >= ERASE_LEN + 8
            && cell_width_of(&want[y]) + ERASE_LEN as u16 + 2 < screen_w
    })?;
    let chars: Vec<char> = want[row].chars().collect();
    let start = chars.len() - ERASE_LEN;
    let text: String = chars[start..].iter().collect();
    let col = cell_col(&want[row], start);
    let out = term.backend_mut();
    write!(out, "\x1b[{};{}H{}", row + 1, col + 1, " ".repeat(ERASE_LEN)).ok()?;
    out.flush().ok()?;
    Some(Erased {
        row: row as u16,
        col,
        text,
    })
}

/// Возвращает стёртое на место: следующий кадр обязан стартовать с чистого
/// экрана, иначе он получит настоящую находку, подписанную чужим классом.
fn restore_span(term: &mut Terminal<CrosstermBackend<Tap>>, erased: &Erased) {
    let out = term.backend_mut();
    let _ = write!(
        out,
        "\x1b[{};{}H{}",
        erased.row + 1,
        erased.col + 1,
        erased.text
    );
    let _ = out.flush();
}

fn mismatches(want: &[String], got: &[String]) -> usize {
    let mut bad = want.len().abs_diff(got.len());
    for (w, g) in want.iter().zip(got.iter()) {
        if w != g {
            bad += 1;
        }
    }
    bad
}

/// Захват с перезахватами: расхождение, пережившее все повторы, — устойчивое.
fn capture_until_stable(want: &[String]) -> Option<Vec<String>> {
    let mut got = screen_check::capture_screen()?;
    let mut retries = 0;
    while got != want && retries < CAPTURE_RETRIES {
        std::thread::sleep(CAPTURE_DELAY);
        got = screen_check::capture_screen()?;
        retries += 1;
    }
    Some(got)
}

/// Сетка без рамок и пробелов, склеенная строками: маркер переживает перенос
/// строки терминалом, но не переживает съеденный хвост.
fn flatten(rows: &[String]) -> String {
    rows.iter()
        .map(|row| {
            row.chars()
                .filter(|c| *c != ' ' && *c != '\u{2502}')
                .collect::<String>()
        })
        .collect()
}

/// Идентификатор окна, которому принадлежит панель: `resize-window` понимает
/// только окно, а не панель.
fn pane_window() -> Option<String> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let out = Command::new("tmux")
        .args(["display-message", "-p", "-t"])
        .arg(&pane)
        .arg("#{window_id}")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn resize_window(window: &Option<String>, width: u16) -> bool {
    let Some(window) = window else { return false };
    Command::new("tmux")
        .args(["resize-window", "-t"])
        .arg(window)
        .args(["-x", &width.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn report_line(report: &mut std::fs::File, line: &str) {
    let _ = writeln!(report, "{line}");
    let _ = report.flush();
}

fn logln(log: &mut std::fs::File, text: &str) {
    let _ = writeln!(log, "{text}");
    let _ = log.flush();
}

/// Состояние панели человеческим языком; «состояние недоступно» — вне tmux.
fn view_text(view: Option<screen_check::PaneView>) -> String {
    match view {
        Some(v) => format!(
            "{}, прокрутка {} строк, {}×{}",
            if v.in_mode { "режим копирования" } else { "обычный режим" },
            v.scroll_position,
            v.geometry.0,
            v.geometry.1
        ),
        None => "состояние недоступно".to_string(),
    }
}

fn restore(stdout: &mut io::Stdout, caps: &TerminalCapabilities) {
    let _ = caps.disable_all(stdout);
    let _ = execute!(stdout, LeaveAlternateScreen);
    let _ = disable_raw_mode();
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests {
    use super::{odd_cells, parse_from, PathBuf};

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("render-sim".to_string())
            .chain(args.iter().map(|s| s.to_string()))
            .collect()
    }

    /// `--selfheal=0` означает «выключено». Первая реализация сравнивала значение
    /// со строкой `"false"`, поэтому ноль самоисцеление включал: прогон,
    /// задуманный без вмешательства, незаметно делал `clear()` на каждой находке
    /// и замерял уже не тот режим.
    #[test]
    fn t_a_zero_flag_switches_the_feature_off() {
        for off in ["0", "false", "off", ""] {
            let args = parse_from(argv(&[&format!("--selfheal={off}")]));
            assert!(!args.selfheal, "значение {off:?} обязано выключать");
        }
        for on in ["1", "true", "on"] {
            let args = parse_from(argv(&[&format!("--selfheal={on}")]));
            assert!(args.selfheal, "значение {on:?} обязано включать");
        }
    }

    /// Числовые флаги и пути доезжают как есть — на них держатся все режимы
    /// прогона, а паника в парсере среди живого терминала особенно противна.
    #[test]
    fn t_numbers_and_paths_come_through() {
        let args = parse_from(argv(&[
            "--frames=7",
            "--history=3",
            "--resize-every=0",
            "--log=/tmp/sim.log",
        ]));
        assert_eq!(args.frames, 7);
        assert_eq!(args.history, 3);
        assert_eq!(args.resize_every, 0);
        assert!(!args.selfheal, "по умолчанию самоисцеление выключено");
        assert_eq!(args.log, PathBuf::from("/tmp/sim.log"));
    }

    /// Голый флаг не обязан есть следующий аргумент. `--selfheal --frames=9`
    /// читалось как «selfheal = --frames=9», из-за чего `--frames` молча
    /// проглатывался, а feature оставался в дефолте: прогон «без вмешательства»
    /// незаметно работал с вмешиванием.
    #[test]
    fn t_a_bare_flag_does_not_eat_the_next_flag() {
        let args = parse_from(argv(&["--selfheal", "--frames=9"]));
        assert!(args.selfheal, "голый флаг — это «включено»");
        assert_eq!(args.frames, 9, "frames не должен быть съеден значением selfheal");

        let args = parse_from(argv(&["--frames", "5", "--selfheal=0"]));
        assert_eq!(args.frames, 5, "число через пробел по-прежнему значение");
        assert!(!args.selfheal);
    }

    /// `odd_cells` мерил ширину суммой скаляров, а не шириной клетки: клетке с
    /// широким скаляром paint выставил `ForcedWidth(1)` — а дамп продолжал
    /// звать её «странной ширины 2», обвиняя нашу модель в том, чего она не
    /// рисовала (тот же класс ошибки, что `screen_check::want_rows` до фикса
    /// шагом по скалярам). Честный дамп такую клетку не трогает, но голую
    /// широкую видеть не разучился.
    #[test]
    fn t_odd_cells_shows_the_cell_width_not_the_scalar_sum() {
        use ratatui::buffer::{Buffer, CellDiffOption};
        use ratatui::layout::Rect;
        use std::num::NonZeroU16;
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        buf[(0, 0)].set_symbol("\u{304d}").set_diff_option(
            ratatui::buffer::CellDiffOption::ForcedWidth(NonZeroU16::new(1).unwrap()),
        );
        buf[(1, 0)].set_symbol("!");
        let odd = odd_cells(&buf);
        assert!(
            !odd.iter().any(|(_, _, s, _)| s == "\u{304d}"),
            "клетка с ForcedWidth(1) обычная; старая мера звала её шириной 2: {odd:?}"
        );
        buf[(2, 0)].set_symbol("\u{304d}");
        let odd = odd_cells(&buf);
        assert!(
            odd.contains(&(2, 0, "\u{304d}".to_string(), 2u16)),
            "голая широкая клетка остаётся в дампе с шириной 2: {odd:?}"
        );
    }
}
