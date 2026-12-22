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
//! * оракул траектории прокрутки (`--db-history`): жест вверх обязан двигать
//!   либо окно, либо длину ленты (подгрузка из базы). Стоять на месте разрешено
//!   только в двух местах — у потолка читателя и на самом верху ленты;
//! * оракул `End` (`--db-history`): после похода на самый верх самое свежее
//!   сообщение базы обязано вернуться в ленту — за потолком его в буфере нет,
//!   и `scroll_to_bottom` туда не дотягивается;
//! * каждый кадр пишется в machine-readable отчёт, а код выхода ненулевой,
//!   если найдено хоть что-то: прогон обязан сам отвечать «виноват или нет».
//!
//! Запуск (в отдельном окне tmux, stderr НЕ перенаправлять — иначе трейс
//! паники не дойдёт до панели и проверка паник-хука потеряет смысл):
//!
//! ```text
//! cargo run --release --bin render-sim -- --pane %24 --frames 400 \
//!     --history=200 --db-history=6000 \
//!     --log /run/user/1000/taileater/sim.log \
//!     --report /run/user/1000/taileater/sim.jsonl
//! ```
//!
//! Без `--db-history` базы нет — стенд проверяет только нарисованное и к
//! подгрузке архива слеп. С нею лента упирается в потолок за десяток страниц,
//! и оба оракула прокрутки включаются.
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
use xmpp_tui::history::{Direction, History};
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
    /// Сколько строк лежит в SQLite (`--db-history`). Ноль — базы нет, и стенд
    /// физически не видит путь «буфер кончился, дальше база»: ровно так он
    /// встречал дефекты прокрутки до 2026-12-21 и прошёл мимо них.
    db_history: usize,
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
            db_history: 0,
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
            "--db-history" => {
                out.db_history = number("--db-history");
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
    /// Кадры, где прокрутку вверх заклинило: жест был, а не двинулось ни окно,
    /// ни длина ленты — читатель стоит на месте.
    wedged: usize,
    /// Кадры, где вверх не двинулись по законной причине: лента упёрлась в
    /// потолок читателя либо окно уже на самом верху.
    stuck_legit: usize,
    /// `End` после похода вверх не вернул к самому свежему сообщению базы.
    stale_tail: usize,
    /// Кадры, где маркера нет и в нашем кадре: строка не попала в окно. Это
    /// прокрутка, а не потерянный символ, — находкой не считается.
    hidden: usize,
    per_group: std::collections::BTreeMap<String, usize>,
}

impl Tally {
    fn total(&self) -> usize {
        self.diff + self.marker + self.unstable + self.blind + self.wedged + self.stale_tail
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

    let (mut app, db_dir) = probe_app(args.history, args.db_history);
    let db_ready = args.db_history > 0;
    // Траектория окна для оракула прокрутки: куда смотрел верх окна на прошлой
    // прокрутке и сколько шагов подряд он не двигался.
    let mut prev_end: Option<usize> = None;
    let mut stuck_streak = 0usize;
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
            let _ = ui::copy_via_osc52(&format!("буфер кадра {frame} \u{65e5}\u{8a9e}"));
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
            // Жест уходит в активный буфер (`scroll_chat` двигает
            // `buffers.active_mut()`), а кадры чередуют активный то с alice,
            // то с комнатой. Оракул обязан мерить тот же буфер, куда ушёл
            // жест, иначе на чётных кадрах он замеряет alice, которую колесо
            // не трогало, и рисует фантомное «заклинило».
            let act = app.buffers.active;
            let pre = {
                let b = &app.buffers.buffers[act];
                (b.messages.len(), b.scroll)
            };
            wheel(&mut app, 5, true);
            wheel(&mut app, 2, false);
            // Оракул траектории. Жест вверх обязан двигать хотя бы одно из
            // двух: окно (пока лента позволяет) или её длину (подгрузка из
            // базы). Если не двигается ничего — читатель стоит на месте, и это
            // ровно тот дефект, из-за которого прокрутку клинило на лимите
            // буфера: `keep_view_in_place` прибавлял `scroll`, обрезка головы
            // тут же убирала строку, а кламп возвращал окно вниз. Легальных
            // причин стоять две: потолок читателя и окно на самом верху ленты.
            if db_ready {
                let b = &app.buffers.buffers[act];
                let (len, scroll, cap) = (b.messages.len(), b.scroll, b.reader_cap());
                let end = len.saturating_sub(scroll);
                if len >= cap || scroll + pane_h as usize >= len {
                    tally.stuck_legit += 1;
                    stuck_streak = 0;
                } else if Some(end) == prev_end {
                    stuck_streak += 1;
                    if stuck_streak >= 2 {
                        tally.wedged += 1;
                        logln(
                            &mut log,
                            &format!(
                                ">>> НАХОДКА wedged: кадр {frame}: вверх не двинулось — окно стоит \
                                 на {end} второй шаг подряд (len={len}, scroll={scroll}, \
                                 потолок={cap}), до жеста было len={}, scroll={}",
                                pre.0, pre.1
                            ),
                        );
                        stuck_streak = 0;
                    }
                } else {
                    stuck_streak = 0;
                }
                prev_end = Some(end);
            }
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
        // Колонки сетки для каждой позиции `want`: без них отчёт и самопроверка
        // адресуют экран индексом свёрнутой строки (см. `screen_check::want_grid`).
        let mut grid: Vec<Vec<u16>> = Vec::new();
        let mut odd: Vec<(u16, u16, String, u16)> = Vec::new();
        let mut area = Rect::new(0, 0, 0, 0);
        let tap_start = tap_pos.load(Ordering::Relaxed);
        render_with_sync(&caps, &mut term, |f| {
            area = f.area();
            ui::ui(f, &app);
            let buf = f.buffer_mut();
            want = screen_check::want_rows(buf);
            grid = screen_check::want_grid(buf);
            odd = odd_cells(buf);
        })?;
        trim_empty_tail(&mut want);
        while grid.last().is_some_and(|r| r.is_empty()) {
            grid.pop();
        }
        let tap_end = tap_pos.load(Ordering::Relaxed);

        // 4. Самопроверка: стереть хвост реальной строки МИМО кадра — ровно
        //    симптом пользователя, воспроизведённый руками стенда. Оракул
        //    обязан это увидеть: иначе его «всё чисто» в остальных кадрах
        //    ничего не значит (см. [`Args::inject_every`]).
        let mut erased: Option<Erased> = None;
        if args.inject_every != 0 && frame % args.inject_every == 0 {
            erased = erase_tail(&mut term, &want, &grid, area.width);
            match &erased {
                Some(e) => logln(
                    &mut log,
                    &format!(
                        "кадр {frame}: САМОПРОВЕРКА — стёрто {} колонок ({} символов) в строке {} \
                         с колонки {} (мимо рендера): {:?}",
                        e.cols,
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
                // `mismatches` считает и разницу числа строк: если все
                // сопоставленные строки совпали, а панель короче, расходящейся
                // строки нет — и давить клетки не по чему.
                if let (Some(w), Some(g)) = (want.get(row), got.get(row)) {
                    logln(
                        &mut log,
                        &format!(
                            "    клетки: {}",
                            diff_cells(w, g, grid.get(row).map_or(&[][..], |r| r))
                        ),
                    );
                }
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
    // Оракул «End к самым свежим». Уходим на самый верх ленты и возвращаемся
    // вниз. За потолком читателя самых свежих строк в буфере нет физически —
    // их срезала обрезка дальнего края, — и `go_to_the_newest` обязан принести
    // их из базы. `scroll_to_bottom` сюда не дотягивается: он опускает окно на
    // то, что в ленте осталось.
    if db_ready {
        app.activate_buffer(idx_chat);
        wheel(&mut app, 600, true);
        // Живые кадры пишутся в ленту без метки (2026), архив датирован 2014.
        // Чтобы оракул проверял ровно возврат ДОТЯНУТОГО хвоста, а не просто
        // живую строку, заводим в базе сообщение заведомо свеже всего, что
        // есть, — ровно как одиночный `z0` в юнит-тесте. Лента под потолком
        // его потеряла снизу; `End` обязан вернуть его последним.
        let fresh = archive_body(args.db_history);
        let fresh_ts = 1_400_000_000 + args.db_history as i64 * 3_600;
        {
            let store = app.history.as_ref().expect("база симуляции");
            let h = store.lock().expect("база симуляции не отравлена");
            h.insert(
                "corpus@example.org",
                "alice@example.org",
                &fresh,
                Direction::Incoming,
                fresh_ts,
            )
            .expect("не записано самое свежее сообщение");
        }
        app.go_to_the_newest();
        let last = app.buffers.buffers[idx_chat]
            .messages
            .last()
            .cloned()
            .unwrap_or_default();
        let want = format!("конец {:05}", args.db_history);
        if !last.contains(&want) {
            tally.stale_tail += 1;
            logln(
                &mut log,
                &format!(
                    ">>> НАХОДКА stale-tail: после похода вверх `End` оставил последней строкой \
                     {last:?}, а самое свежее сообщение базы — {want:?}"
                ),
            );
        }
    }
    restore(&mut stdout, &caps);
    if let Some(dir) = &db_dir {
        let _ = std::fs::remove_dir_all(dir);
    }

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
             провалов самопроверки {}, ресайзов {}, исцелено полным кадром {}/{}, \
             заклинивших прокруток {} (ещё {} стояли законно: потолок/верх ленты), \
             End без свежего хвоста {} ===",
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
            tally.heal_tried,
            tally.wedged,
            tally.stuck_legit,
            tally.stale_tail
        ),
    );
    for (group, bad) in &tally.per_group {
        logln(&mut log, &format!("  класс {group}: находок {bad}"));
    }
    report_line(
        &mut report,
        &format!(
            "{{\"summary\":true,\"frames\":{},\"diff\":{},\"marker\":{},\"hidden\":{},\"blinded_grid\":{},\"unstable\":{},\"blind\":{},\"selftests\":{},\"selftest_caught\":{},\"resizes\":{},\"wedged\":{},\"stuck_legit\":{},\"stale_tail\":{}}}",
            args.frames,
            tally.diff,
            tally.marker,
            tally.hidden,
            tally.blinded_grid,
            tally.unstable,
            tally.blind,
            injections,
            selftest_caught,
            resizes,
            tally.wedged,
            tally.stuck_legit,
            tally.stale_tail
        ),
    );
    let _ = log.flush();
    let _ = report.flush();
    Ok(tally.total())
}

/// Строка локального архива. Маркер в хвосте — то, чем оракул узнаёт самое
/// свежее сообщение базы в ленте.
fn archive_body(i: usize) -> String {
    format!(
        "архив симуляции {i:05} — предыстория, достаточно длинная, чтобы перенос \
         резал строку в разных колонках, конец {i:05}"
    )
}

/// База симуляции: свой каталог в temp, живёт до конца прогона.
fn history_store(rows: usize) -> (std::sync::Arc<std::sync::Mutex<History>>, PathBuf) {
    let path = std::env::temp_dir().join(format!("xmpp-tui-render-sim-{}", std::process::id()));
    std::fs::create_dir_all(&path).expect("не создан каталог базы симуляции");
    let db = History::open_at(&path).expect("не открыта база симуляции");
    for i in 0..rows {
        db.insert(
            "corpus@example.org",
            "alice@example.org",
            &archive_body(i),
            Direction::Incoming,
            1_400_000_000 + i as i64 * 3_600,
        )
        .expect("не записана строка архива симуляции");
    }
    (std::sync::Arc::new(std::sync::Mutex::new(db)), path)
}

/// Стартовая история: буферы не должны быть пустыми — прокрутка и перенос
/// интересны только на непустом буфере.
///
/// `db_history` — сколько строк лежит в SQLite, а не в буфере. С нулём стенд
/// проверяет только нарисованное; с ненулем включается боевой путь подгрузки
/// (`try_auto_load_more` → `load_archive_page` → база) и потолок читателя, за
/// которым лента перестаёт принимать страницы — то есть та ветка, где
/// рождались дефекты прокрутки. Возвращает и каталог базы: удалить его обязан
/// вызывающий.
fn probe_app(history: usize, db_history: usize) -> (App, Option<PathBuf>) {
    let mut db_dir = None;
    let store = if db_history > 0 {
        let (db, path) = history_store(db_history);
        db_dir = Some(path);
        Some(db)
    } else {
        None
    };
    let mut app = App::new(
        "corpus@example.org".into(),
        None,
        UiConfig::default(),
        Theme::edge(),
        false,
        store,
    );
    let idx = app.buffers.get_or_create_chat("alice@example.org");
    if db_history > 0 {
        // Лента должна упёрться в потолок за десяток страниц подгрузки, иначе
        // стенд снова пройдёт мимо ветки, где всё и ломалось.
        app.buffers.buffers[idx].set_max_lines(history.max(8));
    }
    for i in 0..history {
        app.buffers.buffers[idx].push(format!(
            "[2026-01-{:02} 0{:02}:00:00] <alice@test> предыстория симуляции, достаточно длинная, \
             чтобы перенос резал строку в разных колонках, номер {i} и хвост {i}tail0end",
            i % 28 + 1,
            i % 24
        ));
    }
    (app, db_dir)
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

/// Координата расхождения: `cN` — колонка сетки (из таблицы [`screen_check::want_grid`]),
/// `пN` — позиция за свёрнутым хвостом want-строки, где колонки уже нет.
fn place(grid: &[u16], i: usize) -> String {
    match grid.get(i) {
        Some(x) => format!("c{x}"),
        None => format!("п{i}"),
    }
}

/// Расходящиеся клетки строки: колонка, клетка буфера, клетка панели.
///
/// Позиции сторон сопоставлены поскалярно (тем же пространством, что и
/// сравнение), а подписаны КОЛОНКАМИ сетки из `grid`: у свёрнутой строки
/// индекс символа отстаёт от колонки на каждую клетку, где терминал платил
/// два за один скаляр (keycap, VS16). До шести позиций — дальше обычно тот
/// же сдвиг.
fn diff_cells(want: &str, got: &str, grid: &[u16]) -> String {
    let wv: Vec<char> = want.chars().collect();
    let gv: Vec<char> = got.chars().collect();
    let tail = |v: &[char], at: usize| -> String {
        v[at.min(v.len())..].iter().collect::<String>().escape_debug().to_string()
    };
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < wv.len() || i < gv.len() {
        if wv.get(i).is_none() || gv.get(i).is_none() {
            let rest = if wv.get(i).is_some() {
                format!("{} want={:?} got=∅", place(grid, i), tail(&wv, i))
            } else {
                format!("{} want=∅ got={:?}", place(grid, i), tail(&gv, i))
            };
            out.push(rest);
            break;
        }
        let (w, g) = (wv[i], gv[i]);
        if w != g {
            out.push(format!(
                "{} {:?}≠{:?}",
                place(grid, i),
                w.escape_debug().to_string(),
                g.escape_debug().to_string()
            ));
            if out.len() >= 6 {
                break;
            }
        }
        i += 1;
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
#[derive(Debug)]
struct Erased {
    row: u16,
    /// Колонка СЕТКИ, где начинается стирание.
    col: u16,
    /// Сколько КОЛОНОК сетки заняло стирание (широкая клетка — две).
    cols: u16,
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

/// Выбор хвоста для самопроверки: (строка, колонка, ширина, скаляры).
///
/// Экран адресуется ячейками, а не символами, и `want` — строка СВЁРНУТАЯ
/// (нулевые скаляры кластеров из неё выброшены): без таблицы колонок из
/// [`screen_check::want_grid`] стирание уезжало на клетку левее за каждый
/// keycap/VS16 перед хвостом, а обратно летело `ERASE_LEN` пробелами против
/// более широкого хвоста. Стенд получал собственную дыру и собственный сдвиг
/// и затем честно докладывал о них как о находках продукта.
fn pick_tail(want: &[String], grid: &[Vec<u16>], screen_w: u16) -> Option<Erased> {
    for row in (0..want.len()).rev() {
        let chars: Vec<char> = want[row].chars().collect();
        if chars.len() < ERASE_LEN + 8 {
            continue;
        }
        let Some(cells) = grid.get(row) else { continue };
        let start = chars.len() - ERASE_LEN;
        let Some(&col) = cells.get(start) else { continue };
        let text: String = chars[start..].iter().collect();
        let cols = cell_width_of(&text);
        // Стирание в последнюю колонку задело бы pending-wrap, и следующий
        // кадр получил бы пересыл вместо дыры.
        if usize::from(col) + usize::from(cols) + 2 > usize::from(screen_w) {
            continue;
        }
        return Some(Erased {
            row: row as u16,
            col,
            cols,
            text,
        });
    }
    None
}

/// Стирает выбранный хвост пробелами — МИМО рендера.
///
/// Это модель симптома, сделанная руками стенда: дифф после такого не шлёт
/// ничего, потому что `previous`-буфер по-прежнему уверен в стёртых символах.
/// Строку и клетку выбирает [`pick_tail`].
fn erase_tail(
    term: &mut Terminal<CrosstermBackend<Tap>>,
    want: &[String],
    grid: &[Vec<u16>],
    screen_w: u16,
) -> Option<Erased> {
    let erased = pick_tail(want, grid, screen_w)?;
    let out = term.backend_mut();
    write!(
        out,
        "\x1b[{};{}H{}",
        erased.row + 1,
        erased.col + 1,
        " ".repeat(usize::from(erased.cols))
    )
    .ok()?;
    out.flush().ok()?;
    Some(erased)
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
    use super::{
        cell_width_of, diff_cells, odd_cells, parse_from, pick_tail, screen_check, PathBuf,
        ERASE_LEN,
    };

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

    /// `diff_cells` обязан подписывать расхождения КОЛОНКАМИ сетки, а не
    /// шагать по свёрнутой строке шириной её оставшихся скаляров: keycap —
    /// один скаляр на две колонки, и после него прежний разбор докладывал
    /// «c1» там, где клетка стоит в колонке 2 (в живом прогоне стенда это и
    /// было «c56» при клетке x=58 — координата, по которой ничего не найти).
    #[test]
    fn t_diff_cells_names_grid_columns() {
        use ratatui::buffer::{Buffer, Cell, CellDiffOption};
        use ratatui::layout::Rect;
        use std::num::NonZeroU16;

        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        buf[(0, 0)]
            .set_symbol("1\u{FE0F}\u{20E3}")
            .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::new(2).unwrap()));
        buf[(2, 0)] = Cell::from('A');
        buf[(3, 0)] = Cell::from('B');
        let want = screen_check::want_rows(&buf);
        let grid = screen_check::want_grid(&buf);
        assert_eq!(want[0], "1AB", "{want:?}");
        assert_eq!(grid[0], vec![0, 2, 3]);

        // Панель «потеряла» A: позиция в свёрнутой строке — 1, клетка на
        // экране — колонка 2.
        let cells = diff_cells(&want[0], "1B", &grid[0]);
        assert!(cells.contains("c2"), "нужна колонка сетки: {cells}");
        assert!(!cells.contains("c1"), "позиция свёрнутой строки — не координата: {cells}");
    }

    /// Самопроверка стенда стирает хвост «руками», минуя кадр, — и обязана
    /// делать это КОЛОНОКАМИ сетки. Старая мера адресовала клетку индексом
    /// скаляра в свёрнутой строке (`cell_col`): keycap перед хвостом — один
    /// скаляр на две колонки, поэтому стирание прилетало на клетку левее, а
    /// обратно печаталось `ERASE_LEN` пробелами против более широкого хвоста.
    /// То есть стенд сам рисовал дыру и сдвиг, которые потом искал у продукта.
    #[test]
    fn t_pick_tail_blanks_grid_columns_not_scalar_count() {
        use ratatui::buffer::{Buffer, Cell, CellDiffOption};
        use ratatui::layout::Rect;
        use std::num::NonZeroU16;

        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        buf[(0, 0)]
            .set_symbol("1\u{FE0F}\u{20E3}")
            .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::new(2).unwrap()));
        for (i, ch) in "abcdefgh".chars().enumerate() {
            buf[(2 + i as u16, 0)] = Cell::from(ch);
        }
        buf[(10, 0)] = Cell::from('中');
        for (i, ch) in "ijk".chars().enumerate() {
            buf[(12 + i as u16, 0)] = Cell::from(ch);
        }
        let want = screen_check::want_rows(&buf);
        let grid = screen_check::want_grid(&buf);
        assert_eq!(want[0], "1abcdefgh\u{4e2d}ijk", "{want:?}");

        let e = pick_tail(&want, &grid, 40).expect("хвост находится");
        let start = want[0].chars().count() - ERASE_LEN;
        assert_eq!(
            e.col, grid[0][start],
            "клетка берётся из сетки (index {start} свёрнутой строки = колонка {}), \
             старая мера давала {start}",
            grid[0][start]
        );
        assert_eq!(e.row, 0);
        assert_eq!(
            e.cols,
            cell_width_of(&e.text),
            "стирается ровно столько колонок, сколько займёт возврат: {:?}",
            e.text
        );
        assert_eq!(e.cols, ERASE_LEN as u16 + 1, "в хвосте широкая клетка");
        assert!(
            usize::from(e.col) + usize::from(e.cols) + 2 <= 40,
            "стирание не задевает pending-wrap: {e:?}"
        );
    }

    /// Строк без пригодного хвоста много (пустые, короткие, прижатые к правому
    /// краю). `pick_tail` обязана их пропускать, а не вычислять координату
    /// за краем сетки — иначе самопроверка пишет за пределы панели.
    #[test]
    fn t_pick_tail_skips_rows_without_room() {
        use ratatui::buffer::{Buffer, Cell};
        use ratatui::layout::Rect;

        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 3));
        buf[(0, 0)] = Cell::from('x');
        for (i, ch) in "abcdef".chars().enumerate() {
            buf[(1 + i as u16, 1)] = Cell::from(ch);
        }
        for (i, ch) in "abcdefghijkl".chars().enumerate() {
            buf[(1 + i as u16, 2)] = Cell::from(ch);
        }
        let want = screen_check::want_rows(&buf);
        let grid = screen_check::want_grid(&buf);
        assert!(
            pick_tail(&want, &grid, 12).is_none(),
            "хвост упёрся в правый край (колонки 9..13 из 12): {want:?}"
        );
        let e = pick_tail(&want, &grid, 40).expect("в широкой панели хвост есть");
        assert_eq!(e.row, 2, "строка берётся снизу");
    }
}
