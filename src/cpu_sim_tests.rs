//! Симулятор нагрузки для профилирования CPU — не проверка поведения, а стенд.
//!
//! Прогон:
//! ```sh
//! CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command \
//!   cargo test --lib cpu_sim -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Воспроизводит ритм `run_loop` (рендер по `dirty`/видимому таймеру, до
//! `MAX_EVENTS_PER_TICK` событий за проход, `refresh_hotlist` + spell перед
//! кадром) на TestBackend: ростер в 1000 контактов, три MUC-комнаты с
//! участниками и историей, живой 1-на-1, периодический трафик и записка в
//! SQLite с той же частотой, что у настоящего xmpp-таска. Время — wall-clock,
//! процессорное — из `/proc/self/stat`, так что проценты честные для всего
//! процесса; внутри — пофазная атрибуция наносекундами.
//!
//! Функционный профиль — `CPU_SIM_PROF=1` (см. `pmp`): SIGPROF-сэмплы RIP
//! пишутся в `/tmp/pmp-samples.txt` (`CPU_SIM_PROF_OUT`), разметка —
//! `addr2line -f -C -i` по бинарнику, собранному с
//! `CARGO_PROFILE_RELEASE_DEBUG=2`.

use crate::app::{App, RosterEntry, RosterPresence};
use crate::buffer::BufferKind;
use crate::config::UiConfig;
use crate::history::{Direction, History};
use crate::test_harness::{make_msg_event, presence_event, room_join_event, room_presence_with_show};
use crate::xmpp::{XmppCommand, XmppEvent};
use crate::app::roster_key;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use xmpp_parsers::presence::Type as PresType;

/// Процессорное время процесса (utime+stime), секунды. `USER_HZ` = 100.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("/proc/self/stat");
    let after_comm = &stat[stat.rfind(')').expect("comm в скобках") + 2..];
    let f: Vec<&str> = after_comm.split_whitespace().collect();
    let utime: f64 = f[11].parse().expect("utime");
    let stime: f64 = f[12].parse().expect("stime");
    (utime + stime) / 100.0
}

fn wall_secs(from: Instant) -> f64 {
    from.elapsed().as_secs_f64()
}

/// Бедняцкий профайлер: `ITIMER_PROF` гоняет SIGPROF только пока процесс ест
/// CPU — значит сэмпли ровно процессорное время, простой в `poll`/сне в
/// статистику не попадает. Обработчик берёт RIP прерванного контекста и
/// складывает в атомарное кольцо (больше ничего — обработчик асинхронно-
/// сигнально-безопасен); адреса размечает `addr2line` по бинарнику с
/// `CARGO_PROFILE_RELEASE_DEBUG=2`. Сцены метятся в старших битах слова.
/// Без `CPU_SIM_PROF=1` стенд не трогает сигналы вообще.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod pmp {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

    const SIGPROF: i32 = 27;
    const ITIMER_PROF: i64 = 2;
    /// x86_64 syscall table (`asm/unistd_64.h`): alarm=37, getitimer=36,
    /// **setitimer=38**.
    const NR_SETITIMER: i64 = 38;
    /// `uc_mcontext.gregs[REG_RIP]` glibc-овского `ucontext_t` на x86_64:
    /// gregs со смещения 40, `REG_RIP` = 16.
    const RIP_OFF: usize = 40 + 16 * 8;
    const CAP: usize = 1_000_000;

    static SAMPLES: [AtomicU64; CAP] = [const { AtomicU64::new(0) }; CAP];
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static SCENE: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
        fn syscall(num: i64, ...) -> i64;
    }

    #[repr(C)]
    struct ITimerval {
        interval_sec: i64,
        interval_usec: i64,
        value_sec: i64,
        value_usec: i64,
    }

    unsafe extern "C" fn on_sample(_sig: i32, _info: *mut u8, uctx: *mut u8) {
        if uctx.is_null() {
            return;
        }
        let rip = unsafe { *(uctx.add(RIP_OFF) as *const u64) };
        let tag = SCENE.load(Relaxed);
        let i = COUNT.fetch_add(1, Relaxed);
        if i < CAP {
            SAMPLES[i].store(rip | (tag << 56), Relaxed);
        }
    }

    pub fn enabled() -> bool {
        std::env::var("CPU_SIM_PROF").is_ok()
    }

    fn arm(usec: i64) {
        let it = ITimerval {
            interval_sec: 0,
            interval_usec: usec,
            value_sec: 0,
            value_usec: usec,
        };
        let r = unsafe { syscall(NR_SETITIMER, ITIMER_PROF, &it as *const ITimerval, 0usize) };
        assert!(r == 0, "setitimer(ITIMER_PROF) вернул {r}");
    }

    /// 200 мкс на 1% CPU: обработчик стоит единицы процентов самого себя.
    pub fn start() {
        let prev = unsafe { signal(SIGPROF, on_sample as *const u8 as usize) };
        assert_ne!(prev, usize::MAX, "signal(SIGPROF) не поставлен");
        arm(200);
    }

    pub fn scene(n: u64) {
        SCENE.store(n, Relaxed);
    }

    pub fn dump(path: &str) {
        arm(0);
        // Бинарь PIE: RIP из сэмпла — это `база + vaddr`. Без базы адреса
        // неразмечаемы, поэтому первой строкой пишем базу первого отображения
        // самого исполняемого файла из `/proc/self/maps`.
        let exe = std::fs::read_link("/proc/self/exe").expect("/proc/self/exe");
        let exe_s = exe.to_string_lossy().into_owned();
        let maps = std::fs::read_to_string("/proc/self/maps").expect("/proc/self/maps");
        let base = maps
            .lines()
            .find(|l| l.ends_with(&exe_s))
            .and_then(|l| l.split('-').next())
            .and_then(|a| usize::from_str_radix(a, 16).ok())
            .unwrap_or(0);
        let n = COUNT.load(Relaxed).min(CAP);
        let mut out = format!("#base {base:x} #exe {exe_s}\n");
        // Первые отображения (файловое смещение 0) всех файлов: адрес вне
        // бинаря без базы своей библиотеки — мусор. `vaddr = rip - lo`.
        let mut seen = std::collections::HashSet::new();
        for l in maps.lines() {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if cols.len() >= 6 && usize::from_str_radix(cols[2], 16) == Ok(0) && seen.insert(cols[5])
            {
                if let Some((lo, hi)) = cols[0].split_once('-') {
                    out.push_str(&format!("#map {lo} {hi} {}\n", cols[5]));
                }
            }
        }
        out.reserve(n * 22);
        for slot in SAMPLES.iter().take(n) {
            let v = slot.load(Relaxed);
            if v != 0 {
                out.push_str(&format!("{} {:x}\n", v >> 56, v & 0x00FF_FFFF_FFFF_FFFF));
            }
        }
        std::fs::write(path, out).expect("dump pmp");
        println!("pmp: {n} сэмплов, base {base:x} → {path}");
    }
}

/// Детерминированный PRNG: профилирование не любит случайность между прогонами.
struct Xor(u64);
impl Xor {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const ROOMS: [&str; 3] = [
    "dev@conf.example.org",
    "games@conf.example.org",
    "ootky@conf.example.org",
];
const ROOM_NICKS: usize = 40;
const ROOM_SEED_LINES: usize = 150;
const ROSTER_N: usize = 1000;
const SCREEN: (u16, u16) = (160, 50);

const NAMES_RU: [&str; 8] = ["Аня", "Всеволод", "Глеб", "Даша", "Ефим", "Женя", "Юля", "Яков"];
const NAMES_EN: [&str; 8] = ["alice", "bob", "carol", "dave", "erin", "frank", "grace", "heidi"];

/// Ростер на 1000 контактов в 10 группах, ~60% онлайн, кириллица с латиницей
/// вперемешку (разная ширина — это честная нагрузка на layout).
fn seed_roster(app: &mut App) {
    for i in 0..ROSTER_N {
        let jid = format!("contact{i:04}@example.org");
        let display = if i.is_multiple_of(2) {
            format!("{} {}", NAMES_RU[i % NAMES_RU.len()], i)
        } else {
            format!("{}{}", NAMES_EN[i % NAMES_EN.len()], i)
        };
        let presence = match i % 10 {
            0..=5 => RosterPresence::Online,
            6 => RosterPresence::Away,
            7 => RosterPresence::Dnd,
            8 => RosterPresence::Xa,
            _ => RosterPresence::Offline,
        };
        app.roster.insert(
            roster_key(&jid),
            RosterEntry {
                jid,
                display,
                presence,
                groups: vec![format!("G{}", i % 10)],
                roster_name: None,
            },
        );
    }
}

/// Три комнаты: участники через настоящий RoomPresence, история строк — через
/// настоящий RoomMessage, плюс личный чат с историей.
fn seed_rooms(app: &mut App, rng: &mut Xor) {
    for (r, room) in ROOMS.iter().enumerate() {
        app.buffers.get_or_create_muc(room);
        app.handle_xmpp_event(room_join_event(room, "sss", Some("participant")));
        for o in 0..ROOM_NICKS {
            app.handle_xmpp_event(room_presence_with_show(
                room,
                &format!("occ{r}{o:02}"),
                if o % 7 == 0 { Some("away") } else { None },
            ));
        }
        for l in 0..ROOM_SEED_LINES {
            let nick = format!("occ{r}{:02}", rng.below(ROOM_NICKS));
            app.handle_xmpp_event(XmppEvent::RoomMessage {
                room: (*room).to_string(),
                nick,
                body: format!("история комнаты {room} строка {l:03}: обсуждаем протоколы и планы"),
                stamp: None,
            });
        }
    }
    // Личный чат — 80 строк; активной оставляем комнату (как у человека,
    // который сидит в MUC и изредка поглядывает личку).
    for l in 0..80 {
        app.handle_xmpp_event(make_msg_event(
            &format!("личная переписка, реплика {l:02} — как дела с релизом?"),
            "friend@example.org/resource",
        ));
    }
    let room_idx = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == BufferKind::Muc && b.jid.as_deref() == Some(ROOMS[0]))
        .expect("комната в буферах");
    app.activate_buffer(room_idx);
}

/// Тот же `make_app`, что в тестах, но с настоящей SQLite-историей: xmpp-таск
/// пишет в неё на каждое сообщение, и симулятор обязан платить те же налоги.
fn sim_app(db_dir: &Path) -> App {
    let history = Arc::new(Mutex::new(History::open_at(db_dir).expect("history в tempdir")));
    App::new(
        "me@example.org".to_string(),
        None,
        UiConfig::default(),
        crate::theme::Theme::edge(),
        false,
        Some(history),
    )
}

/// Терминал как в `run_loop`: TestBackend вместо crossterm, те же фазы кадра.
struct Stage {
    terminal: ratatui::Terminal<ratatui::backend::TestBackend>,
    app: App,
    history: Arc<Mutex<History>>,
    cmd_rx: mpsc::UnboundedReceiver<XmppCommand>,
}

impl Stage {
    fn new(db_dir: &Path) -> Self {
        let mut app = sim_app(db_dir);
        let history = app.history.clone().expect("history подключена");
        app.ui.tab_bar.enabled = true; // таб-бар как в реальном клиенте
        let (tx, rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(tx);
        let mut rng = Xor(0xC0FFEE);
        seed_roster(&mut app);
        seed_rooms(&mut app, &mut rng);
        app.buffers.refresh_hotlist();
        Self {
            terminal: ratatui::Terminal::new(ratatui::backend::TestBackend::new(
                SCREEN.0, SCREEN.1,
            ))
            .expect("TestBackend"),
            app,
            history,
            cmd_rx: rx,
        }
    }

    /// Кадр ровно в том составе, что у `run_loop`: hotlist + spell + ui.
    fn frame(&mut self) {
        self.app.buffers.refresh_hotlist();
        self.app.update_spell_highlights();
        let app = &self.app;
        self.terminal
            .draw(|f| crate::ui::ui(f, app))
            .expect("draw");
    }

    fn drain_cmds(&mut self) {
        while self.cmd_rx.try_recv().is_ok() {}
    }

    /// xmpp-таск на каждое живое сообщение пишет в SQLite — та же работа,
    /// та же WAL-нагрузка.
    fn store(&self, remote: &str, body: &str, ts: i64) {
        let h = self.history.lock().unwrap();
        let _ = h.insert("me@example.org", remote, body, Direction::Incoming, ts);
    }
}

struct SceneReport {
    name: String,
    wall: f64,
    cpu: f64,
    phases: Vec<(String, Duration)>,
    extra: Vec<String>,
}

impl SceneReport {
    fn print(&self) {
        println!("\n=== {} ===", self.name);
        println!(
            "wall {:.2}s | cpu {:.2}s | {:.0}% одного ядра",
            self.wall,
            self.cpu,
            self.cpu / self.wall * 100.0
        );
        let busy: Duration = self.phases.iter().map(|(_, d)| *d).sum();
        for (phase, d) in &self.phases {
            println!(
                "  {:<28} {:>9.1} ms  ({:>5.1}% wall, {:>5.1}% busy)",
                phase,
                d.as_secs_f64() * 1e3,
                d.as_secs_f64() / self.wall * 100.0,
                if busy.is_zero() {
                    0.0
                } else {
                    d.as_secs_f64() / busy.as_secs_f64() * 100.0
                }
            );
        }
        println!(
            "  {:<28} {:>9.1} ms",
            "прочее (сон цикла/овехед)",
            (self.cpu * 1e9 - busy.as_nanos() as f64).max(0.0) / 1e6
        );
        for line in &self.extra {
            println!("  · {line}");
        }
    }
}

/// Прогон одной сцены: events — (момент от старта, событие). Ритм цикла —
/// как у `run_loop`: до 5 событий за проход, кадр при `dirty` или погасшей
/// отметке «печатает», сон до ближайшего дедлайна вместо
/// `crossterm::event::poll`.
fn run_scene(
    stage: &mut Stage,
    name: &str,
    events: Vec<(f64, XmppEvent)>,
    dur: f64,
    focused: bool,
) -> SceneReport {
    stage.app.focused = focused;
    let mut ph: HashMap<String, Duration> = HashMap::new();
    let mut frames = 0usize;
    let mut events_done = 0usize;
    let mut stores_done = 0usize;

    let cpu0 = cpu_seconds();
    let start = Instant::now();
    // Как в run_loop: кадр по факту изменений, а не по расписанию.
    let mut dirty = true;
    let mut last_render = start;
    let mut it = events.into_iter().peekable();

    while start.elapsed() < Duration::from_secs_f64(dur) {
        // 1. Созревшие события — не больше MAX_EVENTS_PER_TICK за проход.
        for _ in 0..5 {
            let ripe = matches!(it.peek(), Some((at, _)) if wall_secs(start) >= *at);
            if !ripe {
                break;
            }
            let (_, ev) = it.next().unwrap();
            // xmpp-таск пишет живые сообщения в архив до того, как их увидит
            // TUI; платим тем же налогом и заводим его в отдельную фазу.
            match &ev {
                XmppEvent::RoomMessage { room, nick, body, .. } => {
                    let t = Instant::now();
                    stage.store(room, &format!("{nick}: {body}"), 1_700_000_000);
                    *ph.entry("db insert (xmpp task)".to_string()).or_insert(Duration::ZERO) +=
                        t.elapsed();
                    stores_done += 1;
                }
                XmppEvent::Message(msg, jid, _) => {
                    let body = msg
                        .bodies
                        .get(&xmpp_parsers::message::Lang::default())
                        .cloned()
                        .unwrap_or_default();
                    let t = Instant::now();
                    stage.store(&jid.to_string(), &body, 1_700_000_000);
                    *ph.entry("db insert (xmpp task)".to_string()).or_insert(Duration::ZERO) +=
                        t.elapsed();
                    stores_done += 1;
                }
                _ => {}
            }
            let kind: &'static str = match &ev {
                XmppEvent::Presence(..) => "handle presence",
                XmppEvent::RoomPresence { .. } => "handle room presence",
                XmppEvent::RoomMessage { .. } => "handle room message",
                XmppEvent::Message(..) => "handle message",
                XmppEvent::ChatState { .. } => "handle chat state",
                _ => "handle other",
            };
            let t = Instant::now();
            stage.app.handle_xmpp_event(ev);
            *ph.entry(kind.to_string()).or_insert(Duration::ZERO) += t.elapsed();
            events_done += 1;
            dirty = true;
        }
        let t = Instant::now();
        stage.drain_cmds();
        *ph.entry("drain cmd channel".to_string()).or_insert(Duration::ZERO) += t.elapsed();

        // 2. Кадр — как в run_loop: когда есть что показывать (dirty) или
        //    когда сама собой погасла отметка «печатает» (visual_tick_due).
        if dirty || stage.app.visual_tick_due(last_render, Instant::now()) {
            let t = Instant::now();
            stage.frame();
            *ph.entry("frame (hotlist+spell+ui)".to_string()).or_insert(Duration::ZERO) +=
                t.elapsed();
            frames += 1;
            dirty = false;
            last_render = Instant::now();
        }

        // 3. Сон до ближайшего дедлайна — вместо crossterm::event::poll.
        let wake = it
            .peek()
            .map(|(at, _)| start + Duration::from_secs_f64(*at))
            .unwrap_or(start + Duration::from_secs_f64(dur));
        let sleep = wake.saturating_duration_since(Instant::now());
        if !sleep.is_zero() {
            std::thread::sleep(sleep.min(Duration::from_millis(20)));
        }
    }
    let wall = wall_secs(start);
    let cpu = cpu_seconds() - cpu0;
    let mut phases: Vec<(String, Duration)> = ph.into_iter().collect();
    phases.sort_by_key(|(_, d)| std::cmp::Reverse(*d));
    SceneReport {
        name: name.to_string(),
        wall,
        cpu,
        phases,
        extra: vec![
            format!(
                "кадров: {frames} (~{:.1}/с), событий: {events_done}, вставок в SQLite: {stores_done}",
                frames as f64 / wall
            ),
            format!("рендер: по требованию (dirty/таймер отметки), focused={focused}"),
        ],
    }
}

/// Полный прогон: стоимость кадра, простой, трафик, шторм коннекта, SQLite.
#[test]
#[ignore]
fn cpu_sim_idle_and_traffic() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut stage = Stage::new(tmp.path());
    let mut rng = Xor(0xBEEF);

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let prof = pmp::enabled();
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let prof = false;
    #[allow(unused_variables)]
    if prof {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        pmp::start();
    }
    macro_rules! pmp_scene {
        ($n:expr) => {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if prof {
                pmp::scene($n);
            }
        };
    }
    pmp_scene!(1);

    // ── 1. Изолированная стоимость кадра ────────────────────────────────
    let t = Instant::now();
    for _ in 0..200 {
        stage.frame();
    }
    let hot_frame_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    let t = Instant::now();
    for _ in 0..200 {
        let (items, idx) = crate::ui::build_grouped_roster(&stage.app);
        std::hint::black_box(items.len() + idx.len());
    }
    let roster_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    let empty = sim_app(tmp.path());
    let mut empty_term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(SCREEN.0, SCREEN.1)).unwrap();
    let t = Instant::now();
    for _ in 0..200 {
        let app = &empty;
        empty_term.draw(|f| crate::ui::ui(f, app)).unwrap();
    }
    let empty_frame_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    let t = Instant::now();
    for _ in 0..200 {
        stage.app.buffers.refresh_hotlist();
    }
    let hotlist_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    // Разбор+перенос одного окна чата: ровно то, что меряет `chat_viewport`
    // на каждый кадр (высота каждой строки окна = markdown-разбор + перенос).
    let text_width = (SCREEN.0 as usize).saturating_sub(4);
    let win = {
        let buf = stage.app.buffers.active();
        buf.visible_window(SCREEN.1 as usize - 4)
    };
    let t = Instant::now();
    for _ in 0..200 {
        let mut acc = 0usize;
        for i in win.0..win.1 {
            acc += crate::ui::chat_row_height(&stage.app, i, text_width);
        }
        std::hint::black_box(acc);
    }
    let win_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;
    let win_msgs = win.1 - win.0;

    let t = Instant::now();
    for _ in 0..200 {
        stage.app.update_spell_highlights();
    }
    let spell_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    // Клиент без строк в активной комнате: изолирует вклад чата в кадр.
    let mut bare = Stage::new(tmp.path());
    let bare_idx = bare
        .app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == BufferKind::Muc && b.jid.as_deref() == Some(ROOMS[0]))
        .expect("комната");
    bare.app.buffers.buffers[bare_idx].clear_lines();
    let t = Instant::now();
    for _ in 0..200 {
        bare.frame();
    }
    let bare_frame_us = t.elapsed().as_secs_f64() / 200.0 * 1e6;

    println!("\n=== стоимость кадра (TestBackend {SCREEN:?}, 1000 контактов) ===");
    println!("  полный кадр:                        {hot_frame_us:>8.1} мкс");
    println!(
        "  · окно чата ({} msgs: разбор+перенос): {win_us:>8.1} мкс ({:.0}%)",
        win_msgs,
        win_us / hot_frame_us * 100.0
    );
    println!(
        "  · build_grouped_roster:               {roster_us:>8.1} мкс ({:.0}%)",
        roster_us / hot_frame_us * 100.0
    );
    println!("  · refresh_hotlist:                  {hotlist_us:>8.1} мкс");
    println!("  · update_spell_highlights:          {spell_us:>8.1} мкс");
    println!("  кадр пустого клиента:               {empty_frame_us:>8.1} мкс");
    println!("  кадр с пустой комнатой:             {bare_frame_us:>8.1} мкс");

    // ── 2. Простой ──────────────────────────────────────────────────────
    let dur = std::env::var("CPU_SIM_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6.0);
    pmp_scene!(2);
    run_scene(&mut stage, "простой: фокус (рендер по требованию)", vec![], dur, true).print();
    pmp_scene!(3);
    run_scene(&mut stage, "простой: без фокуса (рендер по требованию)", vec![], dur, false).print();

    // ── 3. Периодический трафик ─────────────────────────────────────────
    // ~7.5 станций/с на весь клиент: presence-дрожь, три комнаты, личка,
    // typing, входы/выходы участников. Средний живой клиент, не стресс.
    let tdur = std::env::var("CPU_SIM_TRAFFIC_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20.0);
    let period = 0.133f64; // 7.5/с
    let mut events: Vec<(f64, XmppEvent)> = Vec::new();
    let mut at = 0.1f64;
    let mut i = 0usize;
    while at < tdur - 0.2 {
        let ev = match i % 15 {
            0..=2 => {
                let jid = format!("contact{:04}@example.org", rng.below(ROSTER_N));
                presence_event(
                    &jid,
                    if rng.below(4) == 0 { PresType::Unavailable } else { PresType::None },
                )
            }
            3..=5 => XmppEvent::RoomMessage {
                room: ROOMS[rng.below(3)].to_string(),
                nick: format!("occ{}{:02}", rng.below(3), rng.below(ROOM_NICKS)),
                body: format!("реплика {i} в комнату: как там наш MAM и прочие дыры"),
                stamp: None,
            },
            6..=7 => {
                let room = ROOMS[rng.below(3)];
                let nick = format!("new{i:03}");
                if i.is_multiple_of(2) {
                    room_presence_with_show(room, &nick, None)
                } else {
                    XmppEvent::RoomPresence {
                        room: room.to_string(),
                        nick,
                        available: false,
                        jid: None,
                        affiliation: None,
                        role: None,
                        show: None,
                    }
                }
            }
            8..=9 => {
                let from = format!("friend{}@example.org/res", i % 40);
                make_msg_event(&format!("личное сообщение номер {i}, короткое"), &from)
            }
            10..=11 => XmppEvent::ChatState {
                from: format!("friend{}@example.org/res", i % 40).parse().unwrap(),
                state: if i.is_multiple_of(4) { "paused" } else { "composing" }.to_string(),
            },
            _ => {
                let jid = format!("contact{:04}@example.org", rng.below(ROSTER_N));
                presence_event(&jid, PresType::None)
            }
        };
        events.push((at, ev));
        at += period;
        i += 1;
    }
    pmp_scene!(4);
    run_scene(
        &mut stage,
        &format!("трафик ~{:.1}/с, фокус (каждый кадр — на событие)", 1.0 / period),
        events,
        tdur,
        true,
    )
    .print();

    // ── 4. Шторм коннекта: 1000 presence подряд ─────────────────────────
    pmp_scene!(5);
    let t = Instant::now();
    let cpu0 = cpu_seconds();
    for i in 0..ROSTER_N {
        let jid = format!("contact{i:04}@example.org");
        stage.app.handle_xmpp_event(presence_event(&jid, PresType::None));
    }
    let wall = wall_secs(t);
    let cpu = cpu_seconds() - cpu0;
    println!("\n=== шторм коннекта: 1000 presence подряд ===");
    println!(
        "  {:.1} мс wall, {:.1} мс CPU ({:.0} мкс/станцию)",
        wall * 1e3,
        cpu * 1e3,
        cpu * 1e6 / ROSTER_N as f64
    );

    // ── 5. SQLite-налог: вставка с частотой трафика ─────────────────────
    pmp_scene!(6);
    let n = 100usize;
    let t = Instant::now();
    let cpu0 = cpu_seconds();
    for i in 0..n {
        stage.store(
            "someone@example.org",
            &format!("вставка {i}: текст сообщения для FTS"),
            1_700_000_000 + i as i64,
        );
    }
    let wall = wall_secs(t);
    let cpu = cpu_seconds() - cpu0;
    println!("\n=== SQLite WAL+FTS5: {n} вставок ===");
    println!(
        "  {:.1} мс wall, {:.1} мс CPU ({:.0} мкс/вставку)",
        wall * 1e3,
        cpu * 1e3,
        cpu * 1e6 / n as f64
    );

    println!("\n(проценты — от одного ядра; TestBackend не пишет в pty: реальный флеш терминала добавит единицы % при 5 кадрах/с)");

    if prof {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        pmp::dump(
            &std::env::var("CPU_SIM_PROF_OUT").unwrap_or_else(|_| "/tmp/pmp-samples.txt".into()),
        );
    }
}

/// Мерка, а не проверка: сколько стоит выкладка архивной лавины и во что
/// обходится кадр при полной ленте.
///
/// Обход MAM приносит строки newest-first, каждая с `<delay>`, поэтому все
/// они вставляются в одно и то же место (перед хвостом живых строк), а каждая
/// оплачивает дедуп-скан по буферу и сдвиг всего `Vec`. Это тот же код, что
/// крутится в `run_loop`, но без терминала и без SQLite: в базу пишет
/// xmpp-задача, а не GUI-поток, — значит её налог здесь не измерить (он снят
/// отдельно, см. `xmpp::mam_extract_tests::bench_разбор_выкладки_на_длинном_обходе`).
///
/// Прогон:
/// ```sh
/// CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command \
///   cargo test --lib cpu_sim_лавина -- --ignored --nocapture --test-threads=1
/// ```
#[test]
#[ignore = "мерка производительности, не проверка поведения"]
fn cpu_sim_лавина_архивных_строк() {
    // Столько станций отдаёт живая комната стенда: 41 страница по 50 станций.
    const N: usize = 2008;
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut stage = Stage::new(tmp.path());
    let room = ROOMS[0].to_string();

    let t = Instant::now();
    for _ in 0..100 {
        stage.frame();
    }
    let before_frame_us = t.elapsed().as_secs_f64() / 100.0 * 1e6;

    let t = Instant::now();
    let cpu0 = cpu_seconds();
    for i in (0..N).rev() {
        stage.app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.clone(),
            nick: format!("occ{}", i % ROOM_NICKS),
            body: format!("история-{i:04}: обсуждаем протоколы и планы"),
            stamp: Some(1_700_000_000 + i as i64 * 60),
        });
    }
    let wall = wall_secs(t) * 1e3;
    let cpu = (cpu_seconds() - cpu0) * 1e3;

    let t = Instant::now();
    for _ in 0..100 {
        stage.frame();
    }
    let after_frame_us = t.elapsed().as_secs_f64() / 100.0 * 1e6;

    let lines = stage
        .app
        .buffers
        .buffers
        .iter()
        .find(|b| b.kind == BufferKind::Muc && b.jid.as_deref() == Some(ROOMS[0]))
        .expect("комната")
        .messages
        .len();
    // Бюджет приёма и такт берутся из кода цикла (`App::run_loop`), а не
    // словами: мерка обязана показывать регресс, если кто-то откатит политику.
    let budget = crate::app::MAX_EVENTS_PER_TICK;
    let idle_ms = stage.app.ui.render_idle_ms;
    let passes = N.div_ceil(budget);

    println!("\n=== лавина архива: {N} строк newest-first в активную комнату ===");
    println!(
        "  приём: {:.1} мс wall, {:.1} мс CPU ({:.3} мс/станцию)",
        wall,
        cpu,
        cpu / N as f64
    );
    println!("  строк в буфере после выкладки: {lines}");
    println!("  кадр до лавины: {before_frame_us:.1} мкс, после: {after_frame_us:.1} мкс");
    println!(
        "  бюджет цикла {budget} событий/проход → {passes} проход(а) на всю лавину; \
         сон такта ({idle_ms} мс) между ними не спи — канал неполит"
    );
    // Сквозное время выкладки — арифметика по этой же мере, а НЕ отдельный
    // замер: её держит A/B на стенде (Ш24), а не эта мерка.
    println!(
        "  оценка выкладки лавины (расчёт по мере выше, не замер): ~{:.0} мс",
        cpu + passes as f64 * after_frame_us / 1e3,
    );
}
