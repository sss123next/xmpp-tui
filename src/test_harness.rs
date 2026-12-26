//! Общие хелперы для тестов, вынесенные из `tests.rs`.
//!
//! Импортируется как `use crate::test_harness::*;` в любом тестовом модуле.

pub use crate::tui::*;
pub use ratatui::backend::TestBackend;
pub use ratatui::style::Color;
pub use std::str::FromStr;
pub use xmpp_parsers::jid::BareJid;
pub use xmpp_parsers::jid::Jid;

// ---------------------------------------------------------------------------
// Хелперы создания App
// ---------------------------------------------------------------------------

pub(crate) fn make_app() -> App {
    let mut ui = UiConfig::default();
    // В конфиге tab bar по умолчанию включён, но тесты layout'а считают высоты без него.
    ui.tab_bar.enabled = false;
    App::new(
        "test@example.org".into(),
        None,
        ui,
        crate::theme::Theme::edge(),
        false,
        None,
    )
}

pub(crate) fn make_msg_event(body: &str, from: &str) -> XmppEvent {
    let jid = from.parse::<xmpp_parsers::jid::Jid>().unwrap_or_else(|_| {
        xmpp_parsers::jid::BareJid::from_str(from)
            .map(Jid::from)
            .expect("valid test JID")
    });
    let mut msg = xmpp_parsers::message::Message::new(Some(jid.clone()));
    msg.bodies
        .insert(xmpp_parsers::message::Lang::default(), body.to_string());
    XmppEvent::Message(msg, jid, None)
}

pub(crate) fn room_join_event(room: &str, nick: &str, role: Option<&str>) -> XmppEvent {
    XmppEvent::RoomPresence {
        room: room.into(),
        nick: nick.into(),
        available: true,
        jid: None,
        affiliation: None,
        role: role.map(str::to_string),
        show: None,
    }
}

/// Presence участника с указанной доступностью (`Some("dnd")` и т. п.);
/// `None` — станция без `<show/>`, то есть обычная доступность.
pub(crate) fn room_presence_with_show(
    room: &str,
    nick: &str,
    show: Option<&str>,
) -> XmppEvent {
    XmppEvent::RoomPresence {
        room: room.into(),
        nick: nick.into(),
        available: true,
        jid: None,
        affiliation: None,
        role: None,
        show: show.map(str::to_string),
    }
}

/// Слить всё, что команда успела положить в канал.
pub(crate) fn drain_commands(
    cmd_rx: &mut mpsc::UnboundedReceiver<XmppCommand>,
) -> Vec<XmppCommand> {
    let mut got = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        got.push(cmd);
    }
    got
}

/// Запросы архива среди ушедших команд, развёрнутые до станций. С П.20
/// многостраничный обход ставит на провод `StartMamWalk`, везущий первую
/// страницу внутри себя, — проверка «на проводе был `RequestMam`» без
/// развёртки начала видеть правду молча. Развёртка ничего не ослабляет:
/// под обёрткой лежит ровно тот запрос с теми же границами и курсором.
pub(crate) fn mam_requests(cmds: &[XmppCommand]) -> Vec<&XmppCommand> {
    cmds
        .iter()
        .filter_map(|c| match c {
            XmppCommand::RequestMam { .. } => Some(c),
            XmppCommand::StartMamWalk { first, .. } => match &**first {
                r @ XmppCommand::RequestMam { .. } => Some(r),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Создать SearchResultItem для тестов.
pub(crate) fn make_test_search_item(
    jid: &str,
    body: &str,
    ts: i64,
) -> crate::history::SearchResultItem {
    crate::history::SearchResultItem {
        id: 0,
        jid_local: "me@t".into(),
        jid_remote: jid.into(),
        body: body.into(),
        body_hl: body.into(),
        direction: crate::history::Direction::Incoming,
        timestamp: ts,
        stanza_id: None,
        mam_id: None,
        context_before: vec![],
        context_after: vec![],
    }
}

// ---------------------------------------------------------------------------
// URL / аргументы
// ---------------------------------------------------------------------------

/// Строковый список → argv для `ui.mouse.url_open_cmd`.
pub(crate) fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------------------
// Присутствия (Presence)
// ---------------------------------------------------------------------------

/// Presence-станция от имени `from` с указанным `type`.
pub(crate) fn presence_event(from: &str, kind: xmpp_parsers::presence::Type) -> XmppEvent {
    XmppEvent::Presence(
        xmpp_parsers::presence::Presence::new(kind),
        from.parse::<Jid>().expect("valid test JID"),
    )
}

/// Presence-станция с `show` (тип — обычный `available`).
pub(crate) fn presence_with_show(
    from: &str,
    show: xmpp_parsers::presence::Show,
) -> XmppEvent {
    let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
    pres.show = Some(show);
    XmppEvent::Presence(pres, from.parse::<Jid>().expect("valid test JID"))
}

/// Presence-станция с `<status/>` — текстом доступности. В xmpp-parsers это не
/// поле, а карта «язык → текст», поэтому тест обязан писать в `statuses`:
/// читатель (`App::handle_xmpp_event`) берёт запись без языка, а при её
/// отсутствии первую попавшуюся.
pub(crate) fn presence_with_status(from: &str, status: &str) -> XmppEvent {
    let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
    pres.statuses
        .insert(xmpp_parsers::message::Lang::default(), status.to_string());
    XmppEvent::Presence(pres, from.parse::<Jid>().expect("valid test JID"))
}

/// То же плюс `show` — станции с `dnd` и текстом приходят вместе чаще всего.
pub(crate) fn presence_with_show_and_status(
    from: &str,
    show: xmpp_parsers::presence::Show,
    status: &str,
) -> XmppEvent {
    let mut pres = presence_with_status(from, status);
    if let XmppEvent::Presence(ref mut p, _) = pres {
        p.show = Some(show);
    }
    pres
}

/// `<error/>` внутри presence-станции: в `Presence` отдельного поля для
/// ошибки нет, сервер кладёт её в `payloads`.
pub(crate) fn presence_error_payload(condition: &str, text: &str) -> minidom::Element {
    use minidom::Element;
    let stanza_ns = "urn:ietf:params:xml:ns:xmpp-stanzas";
    let mut err = Element::bare("error", "https://jabber.org/ns/protocol-subset#");
    err.append_child(Element::bare(condition, stanza_ns));
    let mut note = Element::bare("text", stanza_ns);
    note.append_text_node(text);
    err.append_child(note);
    err
}

// ---------------------------------------------------------------------------
// Ввод с клавиатуры
// ---------------------------------------------------------------------------

/// Клавиатурный помощник: нажатие с модификаторами (`kind = Press` —
/// ровно то, что фильтрует `run_loop`).
pub(crate) fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

// ---------------------------------------------------------------------------
// UI / рендер
// ---------------------------------------------------------------------------

/// Клик по пункту меню: `(col, row)` — смещения от левого верхнего угла
/// прямоугольника [`menu_rect`].
pub(crate) fn click_menu_at(app: &mut App, screen: Rect, col: u16, row: u16) {
    let rect = menu_rect(&app.context_menu, screen);
    handle_context_menu_click(
        crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + col,
            row: rect.y + row,
            modifiers: KeyModifiers::NONE,
        },
        app,
        screen,
    );
}

/// Текст собранного кадра построчно — чтобы тест смотрел на интерфейс, а
/// не на внутренние поля.
pub(crate) fn frame_rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    let width = buffer.area.width as usize;
    buffer
        .content()
        .chunks(width)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

/// Настроение в ростере стоит ПОСЛЕ имени контакта, а в строке журнала
/// (`🎭 alice mood: happy`) — перед ним; без этого различия «🎭 в кадре»
/// ничего не доказывало бы: журнал видит тот же смайл.
pub(crate) fn mood_beside_contact(rows: &[String]) -> bool {
    rows.iter().any(|row| {
        matches!(
            (row.find("alice"), row.find('🎭')),
            (Some(name), Some(mood)) if mood > name
        )
    })
}

// ---------------------------------------------------------------------------
// Спелл-чек
// ---------------------------------------------------------------------------

/// App со спелл-чекером на словарике из двух слов.
pub(crate) fn make_app_with_spell() -> App {
    let mut ui = UiConfig::default();
    ui.tab_bar.enabled = false;
    App::new(
        "test@example.org".into(),
        Some(crate::spell::for_test(&["hello", "world"])),
        ui,
        Theme::edge(),
        false,
        None,
    )
}

/// Сколько ячеек поля ввода нарисовано цветом ошибки из темы: в поле
/// ввода его ставит только подсветка опечаток (`error_style`).
pub(crate) fn error_cells(app: &App) -> usize {
    let mut terminal = Terminal::new(TestBackend::new(40, 3)).unwrap();
    terminal
        .draw(|f| f.render_widget(&app.input, f.area()))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|c| c.style().fg == Some(app.theme.error))
        .count()
}

/// Сколько ячеек поля ввода нарисовано подчёркиванием.
pub(crate) fn underlined_cells(app: &App) -> usize {
    let mut terminal = Terminal::new(TestBackend::new(40, 3)).unwrap();
    terminal
        .draw(|f| f.render_widget(&app.input, f.area()))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|c| {
            c.style()
                .add_modifier
                .contains(ratatui::style::Modifier::UNDERLINED)
        })
        .count()
}

// ---------------------------------------------------------------------------
// MAM / buffer helpers
// ---------------------------------------------------------------------------

pub(crate) fn make_mam_msg(from: &Jid, body: &str, stamp: i64) -> XmppEvent {
    let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
    msg.bodies
        .insert(xmpp_parsers::message::Lang::default(), body.to_string());
    XmppEvent::Message(msg, from.clone(), Some(stamp))
}

/// Создать App с `cmd_tx` для перехвата команд.
pub(crate) fn make_app_with_cmd() -> (App, mpsc::UnboundedReceiver<XmppCommand>) {
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.mam_engine.set_min_messages(0);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    app.cmd_tx = Some(cmd_tx);
    (app, cmd_rx)
}

/// Настроить буфер для тестов MAM (создать, активировать, задать max_lines).
/// Вызывает App::activate_buffer, которая триггерит MAM Latest.
pub(crate) fn setup_mam_buffer(app: &mut App, jid: &str) -> usize {
    let buf_idx = app.buffers.get_or_create_chat(jid);
    app.activate_buffer(buf_idx);
    app.buffers.buffers[buf_idx].set_max_lines(500);
    buf_idx
}

/// Создать и активировать буфер без триггера MAM Latest.
pub(crate) fn setup_buffer_no_mam(app: &mut App, jid: &str) -> usize {
    let buf_idx = app.buffers.get_or_create_chat(jid);
    app.buffers.activate(buf_idx);
    app.buffers.buffers[buf_idx].set_max_lines(500);
    buf_idx
}

/// Вставить N MAM-сообщений, отсчитывая timestamp от указанного базового.
pub(crate) fn insert_mam_batch(
    app: &mut App,
    from: &Jid,
    base_stamp: i64,
    count: i64,
    prefix: &str,
) {
    for i in 0..count {
        app.handle_xmpp_event(make_mam_msg(
            from,
            &format!("{prefix} {}", base_stamp + i),
            base_stamp + i,
        ));
    }
}

/// Симулировать MamFinished для JID.
pub(crate) fn sim_mam_finished(
    app: &mut App,
    jid: &Jid,
    complete: bool,
    rsm_after: Option<&str>,
) {
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete,
        target: Some(jid.clone()),
        rsm_after: rsm_after.map(|s| s.to_string()),
        rsm_first: None,
        stable: true,
    });
}

/// Количество data-сообщений (с timestamp) в указанном буфере.
pub(crate) fn data_count(app: &App, buf_idx: usize) -> usize {
    app.buffers.buffers[buf_idx]
        .stamps
        .iter()
        .filter(|s| s.is_some())
        .count()
}

/// Rect для тестов контекстного меню (80×24).
pub(crate) const MENU_SCREEN: Rect = Rect::new(0, 0, 80, 24);
