//! Симуляция «дырявого» MAM-сервера: локальная история без начала, на
//! сервере — пробел в полгода. Проверяет, что догрузка при скролле/PageUp,
//! разрыв между локальными страницами и полная синхронизация проходят
//! сквозь пустые интервалы, а не замерают на их границе.
//!
//! Сервер здесь — не заглушка на один вызов, а модель архива: корпус строк
//! `(ts, id, body)` и честный RSM (XEP-0059): backward-страница отдаёт
//! самые свежие строки выборки и курсор `<first>` — самый старый id
//! страницы; forward — курсор `<after>`. Ключевое свойство живой модели: у
//! запроса «всё старше X» выборка не знает про дыры — пустых промежуточ-
//! ных страниц у RSM физически не бывает, сервер перепрыгивает пробел за
//! один ответ. Клиент, который вместо этого сам нарезает время окнами, на
//! дыре и ломается — ровно это тесты и ловят.

use crate::history::{Direction, History};
use crate::mam::{MamConfig, MamEngine, MamUserCmd, MamWalker, WalkStep};
use crate::test_harness::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

const DAY: i64 = 86_400;
const PEER: &str = "bob@test";

fn now_ts() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

// ---------------------------------------------------------------------------
// Корпус и фальшивый сервер
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Row {
    ts: i64,
    id: String,
    body: String,
}

/// `n` строк с шагом `step`; старейшая — на `oldest_off` секунд раньше базы.
fn block(base: i64, oldest_off: i64, n: usize, step: i64, tag: &str) -> Vec<Row> {
    (0..n)
        .map(|i| Row {
            ts: base - oldest_off + i as i64 * step,
            id: String::new(),
            body: format!("{tag} #{i}"),
        })
        .collect()
}

/// Склеить блоки в возрастающий по ts корпус и выдать ids в порядке возрас-
/// тания — тогда порядок id совпадает с порядком ts, как uid-порядок живого
/// архива.
fn corpus(blocks: Vec<Vec<Row>>) -> Vec<Row> {
    let mut rows: Vec<Row> = blocks.into_iter().flatten().collect();
    rows.sort_by_key(|r| r.ts);
    for (i, r) in rows.iter_mut().enumerate() {
        r.id = format!("s{i:09}");
    }
    rows
}

/// Одна наблюдённая пара: что клиент спросил (для проверок «нет переопроса»).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Query {
    start: Option<i64>,
    end: Option<i64>,
    before: Option<String>,
    after: Option<String>,
}

/// Ответ сервера на один RequestMam.
struct Page {
    rows: Vec<Row>,
    complete: bool,
    /// Курсор forward-продолжения (`<after/>`).
    after: Option<String>,
    /// Курсор backward-продолжения (`<first/>` — самый старый id страницы).
    first: Option<String>,
}

struct FakeServer {
    rows: Vec<Row>,
}

impl FakeServer {
    fn new(rows: Vec<Row>) -> Self {
        Self { rows }
    }

    fn ts_of(&self, id: &str) -> i64 {
        self.rows
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.ts)
            .unwrap_or(i64::MIN)
    }

    fn query(
        &self,
        max: usize,
        start: Option<i64>,
        end: Option<i64>,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Page {
        let lo = start.unwrap_or(i64::MIN);
        let hi = end.unwrap_or(i64::MAX);
        let mut cand: Vec<&Row> = self.rows.iter().filter(|r| r.ts >= lo && r.ts <= hi).collect();
        let max = if max == 0 { cand.len().max(1) } else { max };
        if let Some(a) = after {
            // Forward: всё строже id курсора, страница — вверх по ts.
            let ats = self.ts_of(a);
            cand.retain(|r| r.ts > ats);
            let full = cand.len() > max;
            let rows: Vec<Row> = cand.iter().take(max).map(|r| (*r).clone()).collect();
            Page {
                after: rows.last().map(|r| r.id.clone()),
                first: None,
                complete: !full,
                rows,
            }
        } else {
            // Backward: пустой `<before/>` — без границы (initial_backward).
            if let Some(b) = before.filter(|b| !b.is_empty()) {
                let bts = self.ts_of(b);
                cand.retain(|r| r.ts < bts);
            }
            let n = cand.len();
            let full = n > max;
            // Назад уходим от свежих к старым: страница — последние `max`
            // строк выборки, отдаём её сверху вниз (свежее первым), как
            // живые сервера.
            let slice: &[&Row] = if full { &cand[n - max..] } else { &cand[..] };
            let mut rows: Vec<Row> = slice.iter().map(|r| (*r).clone()).collect();
            let first = rows.first().map(|r| r.id.clone());
            rows.reverse();
            Page {
                after: None,
                first,
                complete: !full,
                rows,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Каркас: приложение + прокачка командного канала
// ---------------------------------------------------------------------------

/// Приложение с крошечной MAM-страницей (5) и обычными регуляторами дыр:
/// порог 7 дней, шаг сегмента 1 день.
fn sim_app() -> (
    App,
    mpsc::UnboundedReceiver<XmppCommand>,
    Arc<Mutex<History>>,
    TempDir,
) {
    let mut ui = UiConfig::default();
    ui.tab_bar.enabled = false;
    let mut app = App::new(
        "me@test".into(),
        None,
        ui,
        crate::theme::Theme::edge(),
        false,
        None,
    );
    app.mam_engine = MamEngine::new(MamConfig {
        page_size: 5,
        gap_fill_days: 7,
        gap_fill_step_days: 1,
        min_messages: 0,
        max_expand_rounds: 5,
    });
    let (tx, rx) = mpsc::unbounded_channel();
    app.cmd_tx = Some(tx);
    let dir = TempDir::with_prefix("xmpp-tui-holesim-").unwrap();
    let hist = Arc::new(Mutex::new(History::open_at(dir.path()).expect("db")));
    app.history = Some(hist.clone());
    (app, rx, hist, dir)
}

fn push_cmds(app: &App, cmds: Vec<XmppCommand>) {
    let tx = app.cmd_tx.as_ref().expect("cmd_tx");
    for c in cmds {
        tx.send(c).unwrap();
    }
}

fn seed(hist: &Arc<Mutex<History>>, rows: &[Row]) {
    let h = hist.lock().unwrap();
    for r in rows {
        h.insert("me@test", PEER, &r.body, Direction::Incoming, r.ts)
            .unwrap();
    }
}

/// Буфер с уже загруженной из SQLite историей — состояние «клиент видел этот
/// разговор раньше». Без `App::activate_buffer`: её Latest запускаем вручную
/// и обслуживаем до конца, чтобы тест владел моментом выгрузки.
fn open_loaded(app: &mut App, limit: usize) -> usize {
    let idx = app.buffers.get_or_create_chat(PEER);
    app.buffers.activate(idx);
    app.buffers.buffers[idx].set_max_lines(500);
    app.load_history_at_offset(PEER, idx, limit, 0);
    idx
}

/// Обслужить всё, что клиент напросил, включая цепочки продолжений.
/// `total` — общий бюджет запросов теста (защита от бесконечного цикла).
///
/// Стенд обязан вести и провод: с П.20 обход живёт в XMPP-задаче — клиент
/// ставит в канал `StartMamWalk` с планом, а `<fin/>` сам заводит следующую
/// станцию, не дожидаясь GUI. Здесь эту роль играет `walks`: без него тест
/// отвечал бы на первую страницу, а продолжение ждало бы пробуждения,
/// которого в тесте нет, и обход встал бы на первой же границе.
fn pump(
    app: &mut App,
    rx: &mut mpsc::UnboundedReceiver<XmppCommand>,
    srv: &FakeServer,
    total: &mut usize,
) -> Vec<Query> {
    let peer: Jid = PEER.parse().unwrap();
    let mut log = Vec::new();
    let mut walks: HashMap<String, MamWalker> = HashMap::new();
    let mut queue: std::collections::VecDeque<(bool, XmppCommand)> = Default::default();
    loop {
        let (from_wire, cmd) = match queue.pop_front() {
            Some(cmd) => cmd,
            None => match rx.try_recv() {
                Ok(cmd) => (false, cmd),
                Err(_) => break,
            },
        };
        if std::env::var_os("XMPP_SIM_TRACE").is_some() {
            let last = app
                .buffers
                .find_by_jid(PEER)
                .and_then(|i| app.buffers.buffers[i].messages.last())
                .cloned()
                .unwrap_or_default();
            eprintln!(
                "{} [{last}] {:?}",
                if from_wire { "ПРОВОД" } else { "ДВИЖОК" },
                match &cmd {
                    XmppCommand::StartMamWalk { to, first, .. } =>
                        format!("обход {to} → {first:?}"),
                    other => format!("{other:?}"),
                }
            );
        }
        let cmd = match cmd {
            XmppCommand::StartMamWalk { to, walker, first } => {
                walks.insert(to.to_bare().to_string(), *walker);
                *first
            }
            other => other,
        };
        let XmppCommand::RequestMam {
            to,
            max,
            start,
            end,
            rsm_before,
            rsm_after,
            ..
        } = cmd
        else {
            // Снятый проводом обход не имеет права доезжать до сервера.
            if let XmppCommand::CancelMamWalk { jid } = &cmd {
                walks.remove(jid);
                queue.retain(|(_, c)| match c {
                    XmppCommand::RequestMam { to, .. } => &to.to_bare().to_string() != jid,
                    _ => true,
                });
            }
            continue;
        };
        *total += 1;
        assert!(*total <= 200, "клиент разослал больше 200 запросов — это цикл");
        log.push(Query {
            start,
            end,
            before: rsm_before.clone(),
            after: rsm_after.clone(),
        });
        let page = srv.query(
            max as usize,
            start,
            end,
            rsm_before.as_deref(),
            rsm_after.as_deref(),
        );
        for r in page.rows {
            app.handle_xmpp_event(make_mam_msg(&peer, &r.body, r.ts));
        }
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: page.complete,
            target: Some(to.clone()),
            rsm_after: page.after.clone(),
            rsm_first: page.first.clone(),
            stable: true,
        });

        // Провод на стенде: та же ветка, что в XMPP-задаче — complete зовёт
        // следующий сегмент, иначе следующая страница по курсору.
        let key = to.to_bare().to_string();
        if let Some(walker) = walks.get_mut(&key) {
            let step = if page.complete {
                walker
                    .next_segment(&to)
                    .map(|(cmd, _)| WalkStep::Page(Box::new(cmd)))
            } else {
                Some(walker.next_page(&to, page.after.clone(), page.first.clone()))
            };
            match step {
                Some(WalkStep::Page(cmd)) => queue.push_back((true, *cmd)),
                _ => {
                    walks.remove(&key);
                }
            }
        }
    }
    log
}

fn visible(app: &App, idx: usize, rows: &[Row]) -> bool {
    rows.iter().all(|r| {
        app.buffers.buffers[idx]
            .messages
            .iter()
            .any(|m| m.contains(&r.body))
    })
}

/// Поднять Latest и обслужить его до конца (до PageEnough).
fn serve_latest(
    app: &mut App,
    rx: &mut mpsc::UnboundedReceiver<XmppCommand>,
    srv: &FakeServer,
    total: &mut usize,
) -> Vec<Query> {
    let result = app.mam_engine.handle_command(MamUserCmd::Latest {
        jid: PEER.parse().unwrap(),
        until: None,
        groupchat: false,
    });
    push_cmds(app, result.commands);
    pump(app, rx, srv, total)
}

// ---------------------------------------------------------------------------
// T1. Хвост без начала + серверная дыра в полгода
// ---------------------------------------------------------------------------

/// Клиент знает только свежий хвост (~10 дней назад), сервер молчит с тех
/// пор и молчал ещё полгода до него. PageUp обязан перепрыгнуть пробел и
/// принести старый кластер, а не переопрашивать одно и то же семидневное
/// окно над дырой на каждом жесте. Флаг `exhausted` от Latest (клиент сам
/// оборвал страницование на середине архива) не имеет права замораживать
/// этот поход.
#[test]
fn t_tail_without_beginning_walks_over_a_half_year_server_hole() {
    let base = now_ts();
    let tail = block(base, 10 * DAY, 8, 3600, "tail");
    let old = block(base, 200 * DAY, 6, 7200, "old");
    let srv = FakeServer::new(corpus(vec![tail.clone(), old.clone()]));
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &tail);
    let idx = open_loaded(&mut app, 50);

    let mut total = 0usize;
    serve_latest(&mut app, &mut rx, &srv, &mut total);
    assert!(
        app.mam_engine.is_exhausted(PEER),
        "остановка Latest на середине архива помечает JID исчерпанным — \
         именно этот флаг и не должен блокировать поход вверх"
    );

    let mut log = Vec::new();
    for _ in 0..6 {
        app.try_auto_load_more(Some(30));
        log.extend(pump(&mut app, &mut rx, &srv, &mut total));
        if visible(&app, idx, &old) {
            break;
        }
    }

    assert!(
        visible(&app, idx, &old),
        "за {} жестов старый кластер так и не пришёл ({:?}) — догрузка \
         упёрлась в серверную дыру",
        log.len(),
        log
    );
    // Дыра в полгода не должна превращаться в пиксельную прокрутку: шесть
    // жестов обязаны уложиться в десяток запросов, а не гонять по 7 пустых
    // сегментов на каждый.
    assert!(
        total <= 15,
        "поход через дыру развился в {total} запросов — окно не сдвигается \
         за дыру: {log:?}"
    );
    assert_eq!(app.buffers.buffers[idx].oldest_stamp, Some(old[0].ts));
}

// ---------------------------------------------------------------------------
// T2. Лента без единой метки: запрос не в 1970-й
// ---------------------------------------------------------------------------

/// Живые сообщения не имеют метки, `oldest_stamp` нет — «старше чего»
/// запросить нечего. Якорь обязан быть «сейчас», а не нулевой отметкой:
/// страница «до 1970 года» пуста на любом сервере, и догрузка молча
/// возвращает пустоту на каждом жесте.
#[test]
fn t_live_only_tail_asks_about_recent_archive_not_the_epoch() {
    let base = now_ts();
    let arch = block(base, DAY, 3, 120, "arch");
    let srv = FakeServer::new(corpus(vec![arch.clone()]));
    let (mut app, mut rx, _hist, _dir) = sim_app();
    let idx = open_loaded(&mut app, 50);
    app.buffers.push_message(idx, "<bob@test> live line".into());

    let mut total = 0usize;
    app.try_auto_load_more(Some(30));
    let log = pump(&mut app, &mut rx, &srv, &mut total);

    assert_eq!(log.len(), 1, "жест вверх = один серверный запрос: {log:?}");
    let q = &log[0];
    let end = q.end.expect("запрос более старых обязан быть ограничен сверху");
    assert!(
        end > 1_600_000_000,
        "end={end} — это запрос к архиву до 1970 года; без oldest_stamp \
         якорем должно быть «сейчас»"
    );
    assert!(
        visible(&app, idx, &arch),
        "сервер отдал свежую страницу архива, но в ленту она не легла"
    );
}

// ---------------------------------------------------------------------------
// T3. Дыра между загруженными страницами
// ---------------------------------------------------------------------------

/// В базе два кластера (полмесяца назад и сорок дней назад) с суточной
/// лентой внутри первого и пустотой между ними; на сервере в пустоте лежат
/// два пропущенных кластера. Страница, начавшаяся из-под разрыва, — сигнал
/// Expand'а; вчерашний флаг `exhausted` (его оставил Latest, ходивший
/// только по свежему окну) не имеет права глушить эту ветку: о межстрочной
/// дыре он ничего не знает.
#[test]
fn t_hole_between_local_pages_fills_from_the_server_even_when_exhausted() {
    let base = now_ts();
    let mid = block(base, 15 * DAY + 59 * 3600, 60, 3600, "mid");
    let deep = block(base, 40 * DAY, 60, 3600, "deep");
    let fill_a = block(base, 25 * DAY, 3, 7200, "fillA");
    let fill_b = block(base, 20 * DAY, 3, 7200, "fillB");
    let srv = FakeServer::new(corpus(vec![
        mid.clone(),
        fill_b.clone(),
        fill_a.clone(),
        deep.clone(),
    ]));
    let mut fill = [fill_a, fill_b].concat();
    fill.sort_by_key(|r| r.ts);
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &mid);
    seed(&hist, &deep);
    // В буфере — ровно средний кластер; глубокий догружается страницами
    // при скролле, и первая же такая страница начнётся из-под дыры.
    let idx = open_loaded(&mut app, 60);
    assert!(visible(&app, idx, &mid) && !visible(&app, idx, &deep));

    let mut total = 0usize;
    serve_latest(&mut app, &mut rx, &srv, &mut total);
    assert!(app.mam_engine.is_exhausted(PEER));

    let mut log = Vec::new();
    for _ in 0..6 {
        // Жест «до самого верха»: PageUp/Home прижимают scroll к верхней
        // границе — только тогда срабатывает автодогрузка.
        app.buffers.buffers[idx].set_scroll(10_000);
        app.try_auto_load_more(Some(30));
        log.extend(pump(&mut app, &mut rx, &srv, &mut total));
        if visible(&app, idx, &fill) {
            break;
        }
    }

    assert!(
        visible(&app, idx, &fill),
        "пропущенные кластеры не догрузились за 6 жестов ({} запросов: {:?})",
        log.len(),
        log
    );
    assert!(total <= 60, "разматывание дыры не должно разориться: {total}");
}

// ---------------------------------------------------------------------------
// T4. Полная синхронизация через дыру (регрессия)
// ---------------------------------------------------------------------------

/// SyncAll листает архив RSM-курсором, а не окнами по времени, — дыра для
/// него пустое место между двумя соседними страницами. Тест-замок: 42
/// сообщения через полугодовой провал должны прийти за `ceil(42/page)`
/// страниц и ни одной больше.
#[test]
fn t_full_sync_crosses_a_half_year_hole_without_stalling() {
    let base = now_ts();
    let old = block(base, 600 * DAY, 30, DAY, "old");
    let near = block(base, 31 * DAY, 12, DAY, "near");
    let srv = FakeServer::new(corpus(vec![old.clone(), near.clone()]));
    let (mut app, mut rx, _hist, _dir) = sim_app();
    let idx = open_loaded(&mut app, 50);

    let mut total = 0usize;
    let result = app.mam_engine.handle_command(MamUserCmd::SyncAll {
        jid: PEER.parse().unwrap(),
        groupchat: false,
    });
    push_cmds(&app, result.commands);
    let log = pump(&mut app, &mut rx, &srv, &mut total);

    assert_eq!(
        log.len(),
        42_usize.div_ceil(5),
        "ни единой лишней страницы через пустоту: {log:?}"
    );
    assert!(visible(&app, idx, &near) && visible(&app, idx, &old));
    assert_eq!(data_count(&app, idx), 42);
    assert_eq!(app.buffers.buffers[idx].oldest_stamp, Some(old[0].ts));
    assert!(!app.mam_engine.has_session(PEER));
    assert!(
        app.mam_engine.is_exhausted(PEER),
        "SyncAll дошёл до дна архива — флаг исчерпания законен"
    );
    let stamps: Vec<i64> = app.buffers.buffers[idx]
        .stamps
        .iter()
        .filter_map(|s| *s)
        .collect();
    for w in stamps.windows(2) {
        assert!(w[0] <= w[1], "лента обязана остаться хронологичной");
    }
}

// ---------------------------------------------------------------------------
// T5. Потолок читателя: догрузка встала, но не сломалась (регрессия)
// ---------------------------------------------------------------------------

/// На потолке `reader_cap` старая страница не принимается и курсор не
/// двигается. Пока локальный архив не исчерпан, MAM звать не за чем —
/// жест обязан молчать, а не слать пустые страницы. После `End` потолок
/// обычный: лента сжимается головой, свежий хвост на месте.
#[test]
fn t_reader_ceiling_pauses_the_walk_without_mam_spam() {
    let base = now_ts();
    let dense = block(base, 300 * 60, 300, 60, "dense");
    let srv = FakeServer::new(corpus(vec![dense.clone()]));
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &dense);
    let idx = open_loaded(&mut app, 10);
    app.buffers.buffers[idx].set_max_lines(10);
    // Прижатое к верху окно: потолок вчетверо больше (40) и режет дальний край.
    app.buffers.buffers[idx].set_scroll(9);

    let mut total = 0usize;
    let mut log = Vec::new();
    for _ in 0..8 {
        app.try_auto_load_more(Some(3));
        log.extend(pump(&mut app, &mut rx, &srv, &mut total));
    }
    let len_at_cap = app.buffers.buffers[idx].messages.len();
    assert_eq!(len_at_cap, 40, "потолок читателя — 4·max_lines");
    assert!(
        log.is_empty(),
        "на потолке локальный архив ещё не кончен — MAM слать не за чем: {log:?}"
    );

    app.go_to_the_newest();
    let b = &app.buffers.buffers[idx];
    assert_eq!(
        b.messages.len(),
        10,
        "без скролла назад потолок — сам max_lines"
    );
    assert!(
        b.messages.last().unwrap().contains(&dense.last().unwrap().body),
        "End обязан привести к самому свежему сообщению"
    );
}

// ---------------------------------------------------------------------------
// T6. Открытие разговора с дырой в уже загруженной истории
// ---------------------------------------------------------------------------

/// SQLite выгружен в ленту целиком, но между её строками — месяц пустоты,
/// и на сервере в этой пустоте есть сообщения. Жест вверх такую дыру не
/// увидит: страница пересекла её одним прыжком, курсор уже под ней. Единственный,
/// кто видит картину штампов целиком, — активация: она обязана дождаться
/// свою Latest-сессию и затем один раз спросить сервер именно про интервал
/// пустоты (не про «последние N дней», которые подходят любому живому
/// разговору).
#[test]
fn t_opening_history_with_an_internal_hole_fills_it() {
    let base = now_ts();
    let up = block(base, 2 * DAY, 6, 3600, "up");
    let down = block(base, 40 * DAY, 5, 3600, "down");
    let sink = block(base, 25 * DAY, 4, 7200, "sink");
    let srv = FakeServer::new(corpus(vec![up.clone(), sink.clone(), down.clone()]));
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &[up.clone(), down.clone()].concat());
    let idx = app.buffers.get_or_create_chat(PEER);
    app.buffers.buffers[idx].set_max_lines(500);

    let mut total = 0usize;
    app.activate_buffer(idx);
    let log = pump(&mut app, &mut rx, &srv, &mut total);

    assert!(
        visible(&app, idx, &sink),
        "открыли буфер — локальную пустоту так и не заполнили \
         ({} запросов: {:?})",
        log.len(),
        log
    );
    assert!(
        log.len() <= 45,
        "заполнение пустоты сегментами, а не полным обходом архива: {}",
        log.len()
    );
    assert!(visible(&app, idx, &up) && visible(&app, idx, &down));
}

// ---------------------------------------------------------------------------
// T7. Плотная история: активация не имеет права на сегментный допрос
// ---------------------------------------------------------------------------

/// Замок против возврата к триггеру «now − oldest_stamp > порог»: под него
/// подходит любой живой разговор, и каждая смена буфера выливалась бы в
/// каскад сегментных запросов. Ровной истории соответствует ровно одна
/// страница Latest.
#[test]
fn t_opening_dense_history_asks_nothing_but_latest() {
    let base = now_ts();
    let dense = block(base, 2 * DAY, 20, 3600, "dense");
    let srv = FakeServer::new(corpus(vec![dense.clone()]));
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &dense);
    let idx = app.buffers.get_or_create_chat(PEER);
    app.buffers.buffers[idx].set_max_lines(500);

    let mut total = 0usize;
    app.activate_buffer(idx);
    let log = pump(&mut app, &mut rx, &srv, &mut total);

    assert_eq!(
        log.len(),
        1,
        "одна страница Latest, никаких заполняющих сегментов: {log:?}"
    );
    assert!(visible(&app, idx, &dense));
}

// ---------------------------------------------------------------------------
// T8. Мёртвая дыра не переопрашивается при повторной активации
// ---------------------------------------------------------------------------

/// Если сервер про пустоту промолчал, пустота от этого не стала живой:
/// первая активация израсходовала на неё сегменты, повторная не имеет
/// права тратить их снова.
#[test]
fn t_dead_hole_is_not_requestioned_on_reactivation() {
    let base = now_ts();
    let up = block(base, 2 * DAY, 4, 3600, "up");
    let down = block(base, 40 * DAY, 3, 3600, "down");
    let srv = FakeServer::new(corpus(vec![up.clone(), down.clone()]));
    let (mut app, mut rx, hist, _dir) = sim_app();
    seed(&hist, &[up.clone(), down.clone()].concat());
    let idx = app.buffers.get_or_create_chat(PEER);
    app.buffers.buffers[idx].set_max_lines(500);

    let mut total = 0usize;
    app.activate_buffer(idx);
    pump(&mut app, &mut rx, &srv, &mut total);
    let after_first = total;
    assert!(
        after_first > 1,
        "первая активация обязана хотя бы спросить про пустоту: {after_first}"
    );

    app.activate_buffer(idx);
    let log2 = pump(&mut app, &mut rx, &srv, &mut total);
    assert!(
        log2.is_empty(),
        "повторная активация переопрашивает мёртвую дыру: {log2:?}"
    );
}
