//! Тесты всей связки истории: SQLite → буфер → merge → скролл → рендер.
//!
//! Существующие наборы (`tests`, `app_tests`, `mam_tests`, `ui_tests`) покрывают
//! happy path каждой фазы по отдельности. Здесь проверяются швы между ними:
//! что делает парсер ключа дедупа с текстом, пришедшим с сервера; что происходит
//! с параллельным вектором `stamps` при переполнении буфера служебными
//! строками; как ведут себя квитанции XEP-0184, когда эхо-строка уехала из
//! буфера; и что остаётся в базе после удаления разговора.

#[cfg(test)]
mod history_chain {
    use crate::buffer::Buffer;
    use crate::history::{Author, Direction, History, IdKind, MessageId};
    use crate::test_harness::*;
    use crate::ui::line_to_message_key;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    // -----------------------------------------------------------------------
    // Хелперы
    // -----------------------------------------------------------------------

    fn open_db(tag: &str) -> (History, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-chain-{tag}-")).unwrap();
        let history = History::open_at(dir.path()).expect("open test history");
        (history, dir)
    }

    /// Приложение с настоящей (tempdir) базой истории — то есть с тем самым
    /// `Arc<Mutex<History>>`, который делят TUI-поток и XMPP-задача.
    fn app_with_history() -> (App, TempDir) {
        let dir = TempDir::with_prefix("xmpp-tui-chain-app-").unwrap();
        let history = History::open_at(dir.path()).expect("open test history");
        let mut ui = UiConfig::default();
        ui.tab_bar.enabled = false;
        let app = App::new(
            "me@test".into(),
            None,
            ui,
            Theme::edge(),
            false,
            Some(Arc::new(Mutex::new(history))),
        );
        (app, dir)
    }

    fn put(app: &App, jid: &str, body: &str, direction: Direction, ts: i64) {
        let h = app.history.as_ref().expect("history").lock().unwrap();
        h.insert("me@test", jid, body, direction, ts).unwrap();
    }

    fn rows(app: &App, idx: usize) -> Vec<String> {
        app.buffers.buffers[idx].messages.clone()
    }

    fn db_count(app: &App) -> i64 {
        app.history.as_ref().unwrap().lock().unwrap().count().unwrap()
    }

    // -----------------------------------------------------------------------
    // 1. Разбор отображаемой строки — ключ дедупликации
    //
    // Дедуп архива сравнивает строки БД со строками буфера, а строка буфера —
    // это отформатированный текст, часть которого контролируется сервером
    // (ник, тема конференции, тело). Значит парсер обязан быть тотальным:
    // паника здесь — падение клиента от присланного текста.
    // -----------------------------------------------------------------------

    #[test]
    fn t_key_roundtrips_a_rendered_line() {
        let mut app = make_app();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.handle_xmpp_event(make_msg_event("привет", "bob@test/mobile"));
        let line = &app.buffers.buffers[idx].messages[0];
        assert_eq!(
            line_to_message_key(line),
            Some(("bob@test".to_string(), "привет".to_string())),
            "разбор живого строки {line:?}"
        );
    }

    #[test]
    fn t_key_roundtrips_backfilled_and_room_lines() {
        // MAM-строка личного чата и строка комнаты (с тегом комнаты между
        // меткой и ником) должны разбираться одинаково.
        assert_eq!(
            line_to_message_key("🕰️ [2026-01-02 03:04:05] <bob@test> ok"),
            Some(("bob@test".to_string(), "ok".to_string()))
        );
        assert_eq!(
            line_to_message_key("[2026-01-02 03:04:05] [room@conf] <bob> ok"),
            Some(("bob".to_string(), "ok".to_string()))
        );
        // Галочка квитанции прилетает в начало той же строки и не должна
        // лишать её ключа — иначе собственная копия из архива встанет вторым
        // экземпляром.
        assert_eq!(
            line_to_message_key("✓ [2026-01-02 03:04:05] <me> ok"),
            Some(("me".to_string(), "ok".to_string()))
        );
    }

    #[test]
    fn t_key_is_total_on_hostile_input() {
        // Короткие и рваные строки, включая те, что генерирует сам клиент и
        // которые приходят текстом с сервера. Ни одна не должна паниковать.
        for line in [
            "",
            "[",
            "[]",
            "[0]",
            "[0] ",
            "[0] <a>",
            "[0] <a> ",
            "[0] <> x",
            "[0]<>x",
            "[0] <a",
            "[0] text",
            "[0] a > b",
            "🕰️",
            "✓ ",
            "[MAM] <x> y",
            "[2026-01-02 03:04:05] *** <x> y",
            "[🕰️] <a> b",
            "[0] [] <>",
        ] {
            let _ = line_to_message_key(line);
        }
    }

    #[test]
    fn t_key_rejects_service_and_empty_sender_lines() {
        // Служебные строки — не сообщения; ключ с пустым отправителем склеил бы
        // несвязанные строки в одну.
        assert_eq!(line_to_message_key("[MAM] loaded 5 messages"), None);
        assert_eq!(line_to_message_key("[!] network error"), None);
        assert_eq!(line_to_message_key("→ Target set to bob@test"), None);
        assert_eq!(
            line_to_message_key("[2026-01-02 03:04:05] *** bob set the topic"),
            None
        );
        assert_eq!(line_to_message_key("[2026-01-02 03:04:05] <> hi"), None);
    }

    #[test]
    fn t_service_line_cannot_swallow_a_real_message() {
        // Строка уведомления не должна подавлять архивную копию с тем же
        // текстом: парсер обязан отказать ей в ключе, а не разборщить её в
        // `(sender, body)`.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.buffers.buffers[idx].push_notice("[MAM] <bob@test> ok");
        put(&app, "bob@test", "ok", Direction::Incoming, 1_000);
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(
            data_count(&app, idx),
            1,
            "архивное сообщение не съедено служебной строкой: {:?}",
            rows(&app, idx)
        );
    }

    #[test]
    fn t_room_topic_cannot_swallow_a_real_message() {
        // Тема комнаты приходит текстом с сервера. Если в ней `<ник> текст`,
        // наивный разбор увидит здесь реплику и suppression съест настоящую.
        let (mut app, _dir) = app_with_history();
        let room = "room@conf.test";
        let idx = app.buffers.get_or_create_muc(room);
        app.buffers.activate(idx);
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: room.into(),
            nick: "bob".into(),
            topic: "правила: <me> ok".into(),
        });
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "me".into(),
            body: "ok".into(),
            stamp: Some(1_000),
        });
        let hits = rows(&app, idx)
            .iter()
            .filter(|l| l.ends_with("[room@conf.test] <me> ok"))
            .count();
        assert_eq!(hits, 1, "реплика выжила рядом с темой: {:?}", rows(&app, idx));
    }

    // -----------------------------------------------------------------------
    // 2. Переполнение буфера и параллельный вектор меток
    // -----------------------------------------------------------------------

    #[test]
    fn t_trim_survives_lines_without_stamps() {
        // Уведомления пишутся в `messages` мимо `stamps`. Слепой
        // `stamps.drain(..excess)` на таком буфере выходит за границу.
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(3);
        for i in 0..10 {
            buf.push_notice(format!("notice {i}"));
        }
        assert_eq!(buf.messages.len(), 3);
        assert!(buf.stamps.len() <= buf.messages.len());
        // И после ручных вставок в обход `push_notice` trim не паникует.
        buf.messages.push("hand-written".into());
        buf.set_max_lines(2);
        assert_eq!(buf.messages.len(), 2);
        buf.trim_to_max();
        assert!(buf.scroll < buf.messages.len().max(1));
    }

    #[test]
    fn t_trim_keeps_the_window_inside_the_buffer() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(5);
        for i in 0..20 {
            buf.push_stamped(format!("m{i}"), Some(1_000 + i as i64));
        }
        assert_eq!(buf.messages.len(), 5);
        assert_eq!(buf.stamps.len(), 5, "метки не рассинхронизировались");
        let (start, end) = buf.visible_window(3);
        assert!(end <= buf.messages.len() && start <= end);
        assert!(end - start > 0, "окно не пустое");
    }

    #[test]
    fn t_notice_lines_respect_the_ring_limit_end_to_end() {
        // Через настоящий загрузчик: уведомления + пачка архива не могут
        // раздуть буфер выше `max_lines`.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.buffers.buffers[idx].set_max_lines(10);
        for i in 0..8 {
            app.buffers.buffers[idx].push_notice(format!("/whois result {i}"));
        }
        for i in 0..8 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 50, 0);
        let buf = &app.buffers.buffers[idx];
        assert!(
            buf.messages.len() <= 10,
            "буфер не раздут: {}",
            buf.messages.len()
        );
        assert!(buf.stamps.len() <= buf.messages.len());
    }

    /// Лимит буфера не имеет права быть тупиком для чтения истории. Симптом
    /// был такой: на большом архиве окно доходит до верхнего края, приходит
    /// страница, а `len` уже не растёт — значит и `end = len - scroll` не
    /// растёт, шаг вверх перестаёт делаться, а верхняя строка ленты начинает
    /// перебирать прибывающие страницы, до которых окно не доезжает никогда.
    ///
    /// Ушедшему назад ленте разрешено расти до жёсткого потолка
    /// (`Buffer::reader_cap`): там подгрузка честно останавливается, а не
    /// вырезает самые свежие строки ради старых.
    #[test]
    fn t_reading_past_the_buffer_limit_keeps_walking_back() {
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        let cap = 40;
        let height = 6;
        app.buffers.buffers[idx].set_max_lines(cap);
        for i in 0..300i64 {
            put(
                &app,
                "bob@test",
                &format!("m{i:03}"),
                Direction::Incoming,
                1_000 + i,
            );
        }
        // Первая страница — самые свежие 40 строк, буфер сразу на лимите.
        app.load_history_at_offset("bob@test", idx, cap, 0);
        assert_eq!(
            app.buffers.buffers[idx].messages.len(),
            cap,
            "буфер заполнен до лимита"
        );

        let shown = |app: &App| {
            let buf = &app.buffers.buffers[idx];
            let (s, e) = buf.visible_window(height);
            buf.messages[s..e].to_vec()
        };

        let mut cursor = app.buffers.buffers[idx].archive_cursor;
        for page in 0..20 {
            // Читатель ушёл на самый верх ленты (так же считает `try_auto_load_more`).
            let len = app.buffers.buffers[idx].messages.len();
            app.buffers.buffers[idx].set_scroll_pos(len - height, 0);
            let before = shown(&app);
            let (count, _) = app.load_archive_page("bob@test", idx, 10, cursor);
            assert!(count > 0, "страница {page} не пришла");
            cursor = app.buffers.buffers[idx].archive_cursor;
            assert_eq!(
                shown(&app),
                before,
                "подгрузка стр. {page} утащила то, что читатель уже видит"
            );
        }

        let buf = &app.buffers.buffers[idx];
        assert_eq!(
            buf.messages.len(),
            buf.reader_cap(),
            "назад лента растёт до жёсткого потолка и не раздута дальше"
        );
        assert_eq!(buf.stamps.len(), buf.messages.len(), "метки не рассинхронизированы");
        assert!(
            buf.messages.iter().any(|l| l.contains("m299")),
            "свежий хвост съеден подгрузкой: к самым новым строкам обязан \
             возвращать End, а не /search: {:?}",
            buf.messages.last()
        );
        assert!(
            buf.messages.iter().any(|l| l.contains("m140")),
            "история ушла в прошлое далеко за лимит (12 страниц по 10): {:?}",
            buf.messages.first()
        );
        assert!(
            !buf.messages.iter().any(|l| l.contains("m130")),
            "за потолком подгрузка не должна вырезать свежее, чтобы впихнуть старое: \
             курсор остаётся и страница будет прочитана, когда окно уйдёт вниз"
        );
    }

    /// `Home` — тоже жест вверх: прыжок к самому старому сообщению буфера
    /// обязан потянуть следующую страницу архива.
    ///
    /// Подгрузка висела только на ветках `PageUp` и колеса мыши, поэтому
    /// `Home` упирался в потолок: человек оказывался в начале того, что уже
    /// лежит в памяти, и дальше история не двигалась ни на строку.
    #[test]
    fn t_the_jump_to_the_top_loads_history_too() {
        use crate::app::scroll::scroll_chat_top;

        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 0..300i64 {
            put(
                &app,
                "bob@test",
                &format!("m{i:03}"),
                Direction::Incoming,
                1_000 + i,
            );
        }
        app.load_history_at_offset("bob@test", idx, 60, 0);
        let before = rows(&app, idx).len();

        let s = screen_layout(
            Rect::new(0, 0, 80, 16),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(16),
        );
        scroll_chat_top(&mut app, &s);

        let after = rows(&app, idx).len();
        assert!(after > before, "Home не подгрузил архив: {before} -> {after}");
        let buf = &app.buffers.buffers[idx];
        assert_eq!(buf.stamps.len(), buf.messages.len(), "метки не рассинхронизированы");
        assert!(
            buf.messages.iter().any(|l| l.contains("m195")),
            "пришла следующая страница архива, а не повтор уже прочитанного: {:?}",
            buf.messages.first()
        );
        assert!(
            buf.messages.iter().any(|l| l.contains("m299")),
            "подгрузка съела самые свежие строки буфера: {:?}",
            buf.messages.last()
        );
    }

    // -----------------------------------------------------------------------
    // 3. Слияние архива с живым буфером
    // -----------------------------------------------------------------------

    #[test]
    fn t_live_message_is_not_duplicated_by_the_archive() {
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.handle_xmpp_event(make_msg_event("привет", "bob@test"));
        put(&app, "bob@test", "привет", Direction::Incoming, 1_000);
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(
            rows(&app, idx)
                .iter()
                .filter(|l| l.ends_with("привет"))
                .count(),
            1,
            "{:?}",
            rows(&app, idx)
        );
    }

    #[test]
    fn t_repeated_identical_text_survives_the_merge() {
        // Тот же текст дважды от одного отправителя — нормальный диалог.
        // Дедуп по (sender, body) без метки времени терял второй экземпляр.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        // `load_history_since` отсчитывает окно от текущего момента, поэтому
        // строки должны лежать внутри часа до «сейчас».
        let base = time::OffsetDateTime::now_utc().unix_timestamp() - 600;
        put(&app, "bob@test", "ок", Direction::Incoming, base);
        app.load_history_since(idx, "bob@test", 60);
        assert_eq!(data_count(&app, idx), 1, "первая реплика загружена");
        put(&app, "bob@test", "ок", Direction::Incoming, base + 60);
        app.load_history_since(idx, "bob@test", 60);
        assert_eq!(
            data_count(&app, idx),
            2,
            "повтор не потерян при слиянии: {:?}",
            rows(&app, idx)
        );
    }

    #[test]
    fn t_loading_the_same_page_twice_is_idempotent() {
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 0..5 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 50, 0);
        let first = rows(&app, idx);
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(first, rows(&app, idx), "вторая загрузка ничего не добавила");
        app.load_history_since(idx, "bob@test", 60);
        assert_eq!(first, rows(&app, idx), "since-загрузка тоже");
    }

    #[test]
    fn t_archive_rows_keep_chronological_order_regardless_of_arrival() {
        // Страницы читаются назад по времени: сначала свежая (offset 0), затем
        // всё старше и старше — и в буфере обязаны встать хронологически.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 0..6 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 3, 0);
        app.load_history_at_offset("bob@test", idx, 3, 3);
        let all = rows(&app, idx);
        let bodies: Vec<&str> = all
            .iter()
            .map(|l| l.rsplit("> ").next().unwrap())
            .collect();
        assert_eq!(
            bodies,
            vec!["m0", "m1", "m2", "m3", "m4", "m5"],
            "страницы встали в хронологическом порядке"
        );
    }

    #[test]
    fn t_clear_then_reload_brings_the_archive_back() {
        let (mut app, _dir) = app_with_history();
        let (tx, _rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(tx.clone());
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 0..4 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(data_count(&app, idx), 4);
        handle_command("/clear", &mut app, &tx);
        assert!(
            rows(&app, idx)
                .iter()
                .all(|l| !l.contains("> m")),
            "буфер очищен: {:?}",
            rows(&app, idx)
        );
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(
            data_count(&app, idx),
            4,
            "история не потерялась из-за очищенного буфера"
        );
    }

    // -----------------------------------------------------------------------
    // 4. XEP-0184: квитанция должна попадать в своё сообщение
    // -----------------------------------------------------------------------

    fn sent_ids(rx: &mut mpsc::UnboundedReceiver<XmppCommand>, n: usize) -> Vec<String> {
        let mut got = Vec::new();
        while got.len() < n {
            match rx.try_recv() {
                Ok(XmppCommand::SendMessage { id: Some(id), .. }) => got.push(id),
                // Буфер с историей при активации сам заказывает подгрузку.
                Ok(_) => continue,
                Err(e) => panic!("команда не отправлена ({e:?}), получено {}", got.len()),
            }
        }
        got
    }

    #[test]
    fn t_receipt_marks_only_its_own_line() {
        let (mut app, _dir) = app_with_history();
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(tx.clone());
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        handle_command("/msg bob@test first", &mut app, &tx);
        handle_command("/msg bob@test second", &mut app, &tx);
        let ids = sent_ids(&mut rx, 2);

        // Квитанции приходят в обратном порядке и с задержкой.
        app.handle_xmpp_event(XmppEvent::MessageReceipt {
            id: ids[1].clone(),
            from: "bob@test".parse().unwrap(),
        });
        let marked: Vec<usize> = rows(&app, idx)
            .iter()
            .enumerate()
            .filter(|(_, l)| l.starts_with("✓"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(marked.len(), 1, "отмечена ровно одна строка");
        assert!(
            rows(&app, idx)[marked[0]].contains("second"),
            "отмечено не то сообщение: {:?}",
            rows(&app, idx)[marked[0]]
        );

        app.handle_xmpp_event(XmppEvent::MessageReceipt {
            id: ids[0].clone(),
            from: "bob@test".parse().unwrap(),
        });
        let line = rows(&app, idx)
            .into_iter()
            .find(|l| l.contains("first"))
            .expect("эхо осталось на месте");
        assert!(line.starts_with("✓ "), "первое тоже отмечено: {line}");
    }

    #[test]
    fn t_receipt_after_the_echo_left_the_buffer_falls_back_to_status() {
        // Индекс `(buf_idx, msg_idx)` после trim указывает на живое место и на
        // живое сообщение — галочка уезжала не туда. Теперь строка ищется по
        // содержимому, а при неудаче квитанция уходит в статус.
        let (mut app, _dir) = app_with_history();
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(tx.clone());
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        handle_command("/msg bob@test first", &mut app, &tx);
        let ids = sent_ids(&mut rx, 1);

        app.buffers.buffers[idx].set_max_lines(3);
        for i in 0..5 {
            app.buffers.buffers[idx].push(format!("later {i}"));
        }
        assert!(
            !rows(&app, idx).iter().any(|l| l.contains("first")),
            "эхо вытеснено из кольца"
        );

        app.handle_xmpp_event(XmppEvent::MessageReceipt {
            id: ids[0].clone(),
            from: "bob@test".parse().unwrap(),
        });
        assert!(
            !rows(&app, idx).iter().any(|l| l.starts_with("✓")),
            "ни одна чужая строка не отмечена: {:?}",
            rows(&app, idx)
        );
        assert!(
            rows(&app, 0).iter().any(|l| l.starts_with("✓ bob received")),
            "квитанция видна в статусе: {:?}",
            rows(&app, 0)
        );
    }

    #[test]
    fn t_receipt_for_an_unknown_id_never_marks_anything() {
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        app.handle_xmpp_event(make_msg_event("привет", "bob@test"));
        app.handle_xmpp_event(XmppEvent::MessageReceipt {
            id: "no-such-id".into(),
            from: "bob@test".parse().unwrap(),
        });
        assert!(!rows(&app, idx).iter().any(|l| l.starts_with("✓")));
    }

    // -----------------------------------------------------------------------
    // 5. Комнаты: дедуп повторной выкладки архива
    // -----------------------------------------------------------------------

    fn room_msg(room: &str, nick: &str, body: &str, stamp: Option<i64>) -> XmppEvent {
        XmppEvent::RoomMessage {
            room: room.into(),
            nick: nick.into(),
            body: body.into(),
            stamp,
        }
    }

    #[test]
    fn t_replayed_room_archive_line_is_not_duplicated() {
        let mut app = make_app();
        let room = "room@conf.test";
        let idx = app.buffers.get_or_create_muc(room);
        app.activate_buffer(idx);
        app.handle_xmpp_event(room_msg(room, "bob", "привет", Some(1_000)));
        app.handle_xmpp_event(room_msg(room, "bob", "привет", Some(1_000)));
        assert_eq!(
            rows(&app, idx)
                .iter()
                .filter(|l| l.contains("привет"))
                .count(),
            1,
            "повтор станза-id из архива не удвоил строку: {:?}",
            rows(&app, idx)
        );
    }

    #[test]
    fn t_repeated_room_text_with_newer_stamp_survives() {
        let mut app = make_app();
        let room = "room@conf.test";
        let idx = app.buffers.get_or_create_muc(room);
        app.activate_buffer(idx);
        app.handle_xmpp_event(room_msg(room, "bob", "ок", Some(1_000)));
        app.handle_xmpp_event(room_msg(room, "bob", "ок", Some(1_060)));
        assert_eq!(
            rows(&app, idx)
                .iter()
                .filter(|l| l.ends_with("ок"))
                .count(),
            2,
            "разные секунды — разные реплики"
        );
    }

    #[test]
    fn t_room_messages_from_different_nicks_are_not_merged() {
        let mut app = make_app();
        let room = "room@conf.test";
        let idx = app.buffers.get_or_create_muc(room);
        app.activate_buffer(idx);
        app.handle_xmpp_event(room_msg(room, "bob", "ok", Some(1_000)));
        app.handle_xmpp_event(room_msg(room, "alice", "ok", Some(1_000)));
        assert_eq!(
            rows(&app, idx)
                .iter()
                .filter(|l| l.ends_with("ok"))
                .count(),
            2
        );
    }

    /// Как `put`, но с известным автором — ник и полный адрес, как их принёс
    /// сервер (`from` комнаты = `комната/ник`).
    fn put_by(
        app: &App,
        jid: &str,
        body: &str,
        direction: Direction,
        ts: i64,
        author: &Author,
    ) {
        let h = app.history.as_ref().expect("history").lock().unwrap();
        h.insert_with_ids_and_author("me@test", jid, body, direction, ts, &[], author)
            .unwrap();
    }

    /// Архивная реплика комнаты подписана **ником** автора — тем же, чем
    /// подписана живая, — и потому живая копия той же реплики не удваивается:
    /// ключ дедупа строится из отображаемой строки.
    #[test]
    fn t_room_archive_line_is_signed_with_the_nick() {
        let (mut app, _dir) = app_with_history();
        let room = "room@conf.test";
        put_by(
            &app,
            room,
            "привет",
            Direction::Incoming,
            1_000,
            &Author::new("room@conf.test/bob", Some("bob")),
        );

        let idx = app.buffers.get_or_create_muc(room);
        app.activate_buffer(idx);
        let (loaded, _) = app.load_history_at_offset(room, idx, 50, 0);
        assert_eq!(loaded, 1, "реплика подтянута из истории");

        let lines = rows(&app, idx);
        let line = lines
            .iter()
            .find(|l| l.contains("привет"))
            .expect("выгруженная строка");
        assert!(
            line.contains("<bob>"),
            "архив комнаты должен подписывать реплику ником, как и живая лента: {line}"
        );
        assert!(
            !line.contains("<room@conf.test>"),
            "адрес комнаты в позиции автора — не автора: {line}"
        );

        app.handle_xmpp_event(room_msg(room, "bob", "привет", Some(1_000)));
        assert_eq!(
            rows(&app, idx)
                .iter()
                .filter(|l| l.contains("привет"))
                .count(),
            1,
            "та же реплика, пришедшая живьём, удвоилась: {:?}",
            rows(&app, idx)
        );
    }

    // -----------------------------------------------------------------------
    // 6. Скролл и окно
    // -----------------------------------------------------------------------

    #[test]
    fn t_visible_window_tolerates_an_out_of_range_scroll() {
        // `set_scroll` намеренно не поджимает значение (тесты MAM выставляют
        // 999, чтобы проверить реакцию загрузчика), так что рендер обязан
        // пережить выход за границу без паники.
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..5 {
            buf.push(format!("m{i}"));
        }
        buf.set_scroll(999);
        let (start, end) = buf.visible_window(3);
        assert!(start <= end && end <= buf.messages.len());
        buf.set_scroll(0);
        assert_eq!(buf.visible_window(3), (2, 5));
    }

    #[test]
    fn t_prepending_older_pages_does_not_move_the_viewport() {
        // Скролл считается от нового конца, поэтому подгрузка «ещё раньше» не
        // имеет права сдвигать то, что человек уже читает.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 0..10 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 5, 5);
        let buf = &app.buffers.buffers[idx];
        assert_eq!(buf.messages.len(), 5);
        buf.visible_window(3);
        let before = rows(&app, idx);
        let scroll_before = app.buffers.buffers[idx].scroll;
        app.load_history_at_offset("bob@test", idx, 5, 0);
        let after = rows(&app, idx);
        assert_eq!(app.buffers.buffers[idx].scroll, scroll_before);
        assert!(after.len() > before.len());
        assert!(
            after.ends_with(&before[..]),
            "прежние строки остались хвостом: {before:?} -> {after:?}"
        );
    }

    #[test]
    fn t_scroll_reaches_zero_after_a_full_reload_and_focus() {
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        for i in 0..4 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        app.load_history_at_offset("bob@test", idx, 50, 0);
        app.buffers.buffers[idx].scroll_to_top();
        assert!(app.buffers.buffers[idx].scroll > 0);
        app.buffers.buffers[idx].set_scroll(0);
        assert_eq!(app.buffers.buffers[idx].unread, 0);
    }

    #[test]
    fn t_unread_survives_a_trim_of_lines_above_the_window() {
        // Обрезка укорачивает ленту, но не имеет права трогать непрочитанное
        // там, где строки ниже окна целы: прибывающее снизу читатель ещё не
        // видел. Голову ушедшему назад больше не режут вовсе (см.
        // `Buffer::reader_cap`), поэтому проверка на обоих берегах: до потолка
        // счётчик растёт, за потолком — не обещает строк, которых в буфере нет.
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(6);
        for i in 0..4 {
            buf.push(format!("m{i}"));
        }
        buf.set_scroll(2);
        buf.push("new-1".into());
        assert_eq!(buf.unread, 1);
        for i in 0..4 {
            buf.push(format!("x{i}"));
        }
        assert_eq!(buf.messages.len(), 9, "назад лента растёт, а не урезается");
        assert_eq!(buf.unread, 5, "счётчик живёт до фокуса");

        let cap = buf.reader_cap();
        while buf.messages.len() < cap {
            buf.push("z".into());
        }
        buf.push("over".into());
        assert_eq!(buf.messages.len(), cap, "жёсткий потолок соблюдён");
        let (_, end) = buf.visible_window(2);
        assert!(
            buf.unread <= buf.messages.len() - end,
            "бейдж зовёт на {} строк, а ниже окна осталось {} — счётчик врёт \
             после обрезки хвоста",
            buf.unread,
            buf.messages.len() - end
        );
    }

    #[test]
    fn t_set_scroll_clamps_to_the_last_line() {
        // `scroll` за последней строкой рисует пустое окно и роняет
        // hit-тестирование мыши на несуществующие ряды.
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..5 {
            buf.push(format!("m{i}"));
        }
        buf.set_scroll(999);
        assert_eq!(buf.scroll, 4, "за последнюю строку уехать нельзя");
        let (start, end) = buf.visible_window(3);
        assert!(start < end, "окно не схлопнулось в пустоту");
        buf.set_scroll(0);
        assert_eq!(buf.scroll, 0);
        let mut empty = Buffer::new(1, BufferKind::Chat, None, "t".into());
        empty.set_scroll(7);
        assert_eq!(empty.scroll, 0, "пустой буфер не листается");
    }

    #[test]
    fn t_unstamped_lines_hold_the_bottom_of_the_buffer() {
        // Строка без метки — «неизвестно когда», а не «новее всего мира».
        // Уведомления держатся низа экрана: архивный ряд, пришедший для
        // времени новее всех датированных строк, вставляется ПЕРЕД ними.
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push_stamped("[2026-01-01 00:00:00] <bob@test> old".to_string(), Some(1_000));
        buf.push_notice("уведомление");
        assert_eq!(buf.find_insert_pos(2_000), 1, "уведомление не уезжает наверх");
        buf.insert_at(1, "[2026-01-01 00:16:40] <bob@test> newer".into(), Some(2_000));
        assert_eq!(
            buf.stamps.iter().flatten().copied().collect::<Vec<_>>(),
            vec![1_000, 2_000]
        );
        assert_eq!(buf.messages.len(), 3);

        // Буфер целиком из уведомлений — архив встаёт над ними, а не под них
        // (иначе уведомления оказываются прибитыми к верхушке истории).
        let mut only = Buffer::new(0, BufferKind::Chat, None, "t".into());
        only.push_notice("a");
        only.push_notice("b");
        assert_eq!(only.find_insert_pos(1_000), 0);

        // Безметковая строка в середине не блокирует вставку под неё.
        let mut mixed = Buffer::new(0, BufferKind::Chat, None, "t".into());
        mixed.push_stamped("old".into(), Some(1_000));
        mixed.push_notice("посередине");
        mixed.push_stamped("new".into(), Some(3_000));
        assert_eq!(mixed.find_insert_pos(2_000), 2);
    }

    #[test]
    fn t_archive_pages_walk_the_cursor_not_the_buffer_lines() {
        // Курсор (timestamp, id) последней загруженной строки, а не число
        // строк буфера: уведомления и эхо отправителя в буфере лежат, а строк
        // в базе для них нет — на `offset`-пагинации эта разница навсегда
        // проглатывала столько же архивных строк на каждой подгрузке.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        for i in 1..=100 {
            put(&app, "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i);
        }
        for i in 0..30 {
            app.buffers.buffers[idx].push_notice(format!("notice {i}"));
        }
        let jid = "bob@test";

        // Первая подгрузка по авто-скроллу: курсора ещё нет → идёт самая
        // свежая страница, и самые свежие строки пользователь обязан увидеть.
        app.buffers.buffers[idx].set_scroll(20);
        app.try_auto_load_more(Some(10));
        let page1 = rows(&app, idx)
            .iter()
            .filter(|l| l.contains("> m"))
            .count();
        assert_eq!(page1, 50, "страница пришла целиком");
        assert!(
            rows(&app, idx).iter().any(|l| l.ends_with("m100")),
            "самые свежие строки перескочены"
        );
        assert_eq!(app.buffers.buffers[idx].oldest_stamp, Some(1_051));
        assert_eq!(
            app.buffers.buffers[idx].archive_cursor.map(|c| c.0),
            Some(1_051),
            "курсор обязан смотреть на самый древний загруженный ряд"
        );

        // Вторая страница — следующие 50 ДРЕВНИХ, без дыр.
        let cursor = app.buffers.buffers[idx].archive_cursor;
        let (n2, _) = app.load_archive_page(jid, idx, 50, cursor);
        assert_eq!(n2, 50);
        let all = rows(&app, idx)
            .iter()
            .filter(|l| l.contains("> m"))
            .count();
        assert_eq!(all, 100, "ни одна строка архива не потеряна");
        assert_eq!(app.buffers.buffers[idx].oldest_stamp, Some(1_001));

        // Архив кончился — курсор не уезжает в прошлое и не зовёт пустые
        // страницы по кругу.
        let cursor = app.buffers.buffers[idx].archive_cursor;
        let (n3, _) = app.load_archive_page(jid, idx, 50, cursor);
        assert_eq!(n3, 0);
        assert_eq!(
            app.buffers.buffers[idx].archive_cursor.map(|c| c.0),
            Some(1_001),
            "пустая страница не должна двигать курсор"
        );
    }

    #[test]
    fn t_cursor_paging_does_not_skip_rows_sharing_a_timestamp() {
        // Ключ курсора — (timestamp, id), не один timestamp: на чистом `<`
        // все ряды одной секунды, что и граничный, были бы проглочены
        // навсегда (для MAM-пакета, прилетевшего пачкой, это половина страницы).
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        for i in 1..=10 {
            put(&app, "bob@test", &format!("s{i}"), Direction::Incoming, 5_000);
        }
        let jid = "bob@test";
        let (n1, _) = app.load_archive_page(jid, idx, 4, None);
        assert_eq!(n1, 4);
        let cursor = app.buffers.buffers[idx].archive_cursor;
        let (n2, _) = app.load_archive_page(jid, idx, 4, cursor);
        assert_eq!(n2, 4, "ряды той же секунды не проглочены");
        let cursor = app.buffers.buffers[idx].archive_cursor;
        let (n3, _) = app.load_archive_page(jid, idx, 4, cursor);
        assert_eq!(n3, 2, "последний остаток страницы");
        let seen: Vec<String> = rows(&app, idx)
            .iter()
            .filter(|l| l.contains("> s"))
            .cloned()
            .collect();
        assert_eq!(seen.len(), 10, "все 10 рядов одной секунды дошли");
        let mut bodies: Vec<&str> = seen.iter().map(|l| l.rsplit("> ").next().unwrap()).collect();
        bodies.sort_unstable();
        bodies.dedup();
        assert_eq!(bodies.len(), 10, "и ни одного дубля");
    }

    // -----------------------------------------------------------------------
    // 7. База: гонки, целостность, мусор после удаления
    // -----------------------------------------------------------------------

    #[test]
    fn t_concurrent_writers_with_one_stanza_id_store_one_row() {
        let (history, _dir) = open_db("race_ids");
        let history = Arc::new(Mutex::new(history));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let history = Arc::clone(&history);
            handles.push(std::thread::spawn(move || {
                let guard = history.lock().unwrap();
                guard
                    .insert_with_ids(
                        "me@test",
                        "bob@test",
                        "дублирующаяся станза",
                        Direction::Incoming,
                        1_000,
                        &[MessageId::new("same-stanza-id", IdKind::Stanza)],
                    )
                    .unwrap()
                    .is_some()
            }));
        }
        let mut written = 0usize;
        for h in handles {
            if h.join().unwrap() {
                written += 1;
            }
        }
        assert_eq!(written, 1, "записать должен ровно один писатель");
        assert_eq!(history.lock().unwrap().count().unwrap(), 1);
    }

    #[test]
    fn t_parallel_writers_do_not_lose_or_duplicate_rows() {
        let (history, _dir) = open_db("race_rows");
        let history = Arc::new(Mutex::new(history));
        let mut handles = Vec::new();
        for t in 0..4 {
            let history = Arc::clone(&history);
            handles.push(std::thread::spawn(move || {
                for i in 0..25 {
                    let guard = history.lock().unwrap();
                    guard
                        .insert(
                            "me@test",
                            "bob@test",
                            &format!("поток{t} строка{i}"),
                            Direction::Incoming,
                            1_000 + i,
                        )
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(history.lock().unwrap().count().unwrap(), 100);
    }

    #[test]
    fn t_reopening_the_database_keeps_rows_and_consistency() {
        let (history, dir) = open_db("reopen");
        for i in 0..20 {
            history
                .insert("me@test", "bob@test", &format!("m{i}"), Direction::Incoming, 1_000 + i)
                .unwrap();
        }
        drop(history);
        let reopened = History::open_at(dir.path()).expect("reopen");
        assert_eq!(reopened.count().unwrap(), 20);
        let conn = rusqlite::Connection::open(dir.path().join("history.db")).unwrap();
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        // FTS external-content не обязан отставать от содержимого.
        assert_eq!(reopened.search("m7", 10).unwrap().len(), 1);
    }

    #[test]
    fn t_dangling_stanza_id_is_repaired_instead_of_silently_dropping() {
        // Висячий `sid` (ссылка на удалённую строку) заставлял
        // `insert_with_ids` отвечать «уже есть» и выбрасывать станзу навсегда.
        let (history, dir) = open_db("dangling");
        history
            .insert_with_ids(
                "me@test",
                "bob@test",
                "первая",
                Direction::Incoming,
                1_000,
                &[MessageId::new("r-1", IdKind::Result)],
            )
            .unwrap();
        assert!(history.knows_id("r-1").unwrap());
        drop(history);
        {
            let conn = rusqlite::Connection::open(dir.path().join("history.db")).unwrap();
            conn.execute_batch("DELETE FROM messages; PRAGMA user_version = 3;")
                .unwrap();
        }
        let reopened = History::open_at(dir.path()).expect("reopen after damage");
        assert!(
            !reopened.knows_id("r-1").unwrap(),
            "мусорная ссылка вычищена миграцией"
        );
        let stored = reopened
            .insert_with_ids(
                "me@test",
                "bob@test",
                "вторая",
                Direction::Incoming,
                1_010,
                &[MessageId::new("r-1", IdKind::Result)],
            )
            .unwrap();
        assert!(stored.is_some(), "станза с восстановленным id записана");
    }

    #[test]
    fn t_delete_thread_leaves_nothing_behind() {
        let (history, _dir) = open_db("delete_thread");
        for jid in ["bob@test", "carol@test"] {
            for i in 0..5 {
                history
                    .insert("me@test", jid, &format!("секрет {jid} {i}"), Direction::Incoming, 1_000 + i)
                    .unwrap();
            }
        }
        assert_eq!(history.search("секрет", 50).unwrap().len(), 10);
        history.delete_thread("bob@test").unwrap();
        assert_eq!(history.count().unwrap(), 5);
        assert_eq!(history.search("секрет", 50).unwrap().len(), 5);
        assert!(history
            .search("bob", 50)
            .unwrap()
            .iter()
            .all(|m| m.jid_remote != "bob@test"));
        // Индексы идентификаторов не должны ссылаться на удалённые строки.
        assert!(
            !history.knows_id("anything").unwrap(),
            "knows_id не должен находить несуществующее"
        );
    }

    #[test]
    fn t_roster_remove_clears_history_for_that_contact_only() {
        let (mut app, _dir) = app_with_history();
        {
            let h = app.history.as_ref().unwrap().lock().unwrap();
            for i in 0..3 {
                h.insert("me@test", "bob@test", &format!("b{i}"), Direction::Incoming, 1_000 + i)
                    .unwrap();
                h.insert("me@test", "carol@test", &format!("c{i}"), Direction::Incoming, 1_000 + i)
                    .unwrap();
            }
        }
        app.handle_xmpp_event(XmppEvent::RosterRemove {
            jid: "bob@test".into(),
        });
        assert_eq!(db_count(&app), 3, "удалён только указанный разговор");
    }

    #[test]
    fn t_poisoned_history_lock_does_not_kill_event_handling() {
        // XMPP-задача и TUI делят один `Arc<Mutex<History>>`. Паника одного
        // потока отравляет мьютекс — второй обязан деградировать, а не упасть.
        let (mut app, _dir) = app_with_history();
        let poison = app.history.as_ref().unwrap().clone();
        let whoops = std::thread::spawn(move || {
            let _guard = poison.lock().unwrap();
            panic!("писатель уронил поток с захваченным history");
        })
        .join();
        assert!(whoops.is_err());

        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.handle_xmpp_event(make_msg_event("привет", "bob@test"));
        app.load_history_at_offset("bob@test", idx, 50, 0);
        app.load_history_since(idx, "bob@test", 60);
        assert!(!rows(&app, idx).is_empty(), "живые сообщения по-прежнему пишутся");
        let before = app.buffers.len();
        app.handle_xmpp_event(XmppEvent::RosterRemove {
            jid: "bob@test".into(),
        });
        app.try_auto_load_more(Some(10));
        assert!(
            app.buffers.len() <= before,
            "отравленный замок не должен ни ронять клиент, ни плодить буферы"
        );
    }

    #[test]
    fn t_written_by_the_xmpp_layer_read_by_the_tui() {
        // Строки в историю пишет только XMPP-задача (`insert_with_ids`); TUI
        // читает её же. Фиксируем границу ответственности: если её собьют,
        // половина тестов на загрузку станет бессмысленной, а сообщения —
        // писаться дважды.
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        app.handle_xmpp_event(make_msg_event("раз", "bob@test"));
        assert_eq!(db_count(&app), 0, "TUI не дублирует запись за XMPP-слоем");
        put(&app, "bob@test", "раз", Direction::Incoming, 1_000);
        app.buffers.buffers[idx].clear_lines();
        app.load_history_at_offset("bob@test", idx, 50, 0);
        assert_eq!(
            data_count(&app, idx),
            1,
            "строка, записанная XMPP-слоем, вернулась загрузкой"
        );
    }

    // -----------------------------------------------------------------------
    // 14. Ход вверх по набитому буферу и ход вниз к самым свежим
    //
    // Оба жеста проверяются на настоящем пути: SQLite → `try_auto_load_more`
    // → `insert_archive_rows` → `scroll_chat`. Прежние сторожа либо эмулировали
    // загрузку (`prepend_stamped` + `trim_far_edge_to_max` руками), либо
    // пересчитывали арифметику скролла внутри теста, поэтому боевой цикл
    // «архивные страницы + приходящие сообщения + буфер на пределе» не
    // проверялся нигде.
    // -----------------------------------------------------------------------

    /// Буфер на пределе, архив с дырами, комната болтает, пока читатель в
    /// истории. Панель обязана остаться полна, а ход вверх — идти.
    #[test]
    fn t_reading_up_a_full_buffer_with_live_traffic_keeps_walking() {
        use crate::app::scroll::{scroll_chat, scroll_chat_top};

        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        // Дыры по десять суток — то, что пользователь называет «большими
        // дырами в истории»: между репликами больше, чем `gap_fill_days`.
        let day = 86_400i64;
        for i in 0..3_000i64 {
            put(
                &app,
                "bob@test",
                &format!("a{i:05}"),
                Direction::Incoming,
                1_400_000_000 + i * 10 * day,
            );
        }
        app.load_archive_page("bob@test", idx, 50, None);

        let s = screen_layout(
            Rect::new(0, 0, 80, 16),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(16),
        );
        let h = s.chat_inner.height as usize;
        scroll_chat_top(&mut app, &s);

        let mut prev: Option<String> = None;
        let mut wedged = 0usize;
        for step in 0..30 {
            // Живая лента не ждёт, пока читатель вернётся: две реплики на шаг.
            for k in 0..2 {
                app.handle_xmpp_event(make_msg_event(&format!("z{step:03}k{k}"), "bob@test"));
            }
            scroll_chat(&mut app, &s, h as isize);
            app.try_auto_load_more(Some(h));

            let buf = app.buffers.active();
            let (st, en) = buf.visible_window(h);
            let anchor = buf
                .messages
                .get(en.saturating_sub(1))
                .cloned()
                .unwrap_or_default();
            let (rows, len, scroll, cut) = (en - st, buf.messages.len(), buf.scroll, buf.cut);
            assert!(
                rows + 1 >= h,
                "шаг {step}: панель потеряла строки — высоте {h} против {rows} строк \
                 (len={len}, scroll={scroll}, cut={cut})"
            );
            if prev.as_deref() == Some(anchor.as_str()) {
                wedged += 1;
            } else {
                wedged = 0;
            }
            assert!(
                wedged < 2,
                "шаг {step}: прокрутку вверх заклинило — лента стоит на {anchor:?} второй \
                 шаг подряд (len={len}, scroll={scroll}, cut={cut}, панель {rows}/{h})"
            );
            prev = Some(anchor);
        }
    }

    /// Читатель ушёл вверх по архиву, буфер на пределе срезал свежие строки,
    /// он жмёт `End`. Держать ленту — обязанность окна, а не хранилища:
    /// станции лежат в SQLite, и вниз обязаны вернуться они, а не огрызок
    /// буфера.
    #[test]
    fn t_the_walk_down_ends_on_the_freshest_message() {
        use crate::app::scroll::{scroll_chat, scroll_chat_top};

        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        let hour = 3_600i64;
        for i in 0..3_000i64 {
            put(
                &app,
                "bob@test",
                &format!("a{i:05}"),
                Direction::Incoming,
                1_400_000_000 + i * hour,
            );
        }
        app.load_archive_page("bob@test", idx, 50, None);
        // Самые свежие реплики записаны XMPP-слоем и стоят в буфере — ровно
        // как после живого разговора.
        for k in 0..3 {
            put(&app, "bob@test", &format!("z{k}"), Direction::Incoming, 4_000_000_000 + k);
            app.handle_xmpp_event(make_msg_event(&format!("z{k}"), "bob@test"));
        }

        let s = screen_layout(
            Rect::new(0, 0, 80, 16),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(16),
        );
        let h = s.chat_inner.height as usize;
        scroll_chat_top(&mut app, &s);
        // Шестьдесят шагов — столько, сколько нужно, чтобы буфер впритирку
        // ушёл в лимит и подстриг хвост дальним краем.
        for _ in 0..60 {
            scroll_chat(&mut app, &s, h as isize);
            app.try_auto_load_more(Some(h));
        }

        app.go_to_the_newest();
        let buf = app.buffers.active();
        let last = buf.messages.last().cloned().unwrap_or_default();
        assert!(
            last.contains("z2"),
            "`End` привёл не к самой свежей реплике разговора: последняя строка буфера \
             {last:?}, а самая свежая — z2 (len={}, scroll={}, cut={})",
            buf.messages.len(),
            buf.scroll,
            buf.cut
        );
    }

    /// То же самое, но упирающееся в ЖЁСТКИЙ потолок: назад лента разрослась до
    /// `reader_cap`, приём строк закрыт с обеих сторон, и самое свежее
    /// сообщение не то что не видно — его нет в буфере. `End` обязан сходить за
    /// ним в SQLite; `scroll_to_bottom` сюда не дотягивается физически.
    #[test]
    fn t_end_past_the_hard_ceiling_fetches_the_tail_from_the_database() {
        use crate::app::scroll::{scroll_chat, scroll_chat_top};

        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        app.buffers.active_mut().set_max_lines(50);
        let hour = 3_600i64;
        for i in 0..600i64 {
            put(
                &app,
                "bob@test",
                &format!("a{i:04}"),
                Direction::Incoming,
                1_400_000_000 + i * hour,
            );
        }
        app.load_archive_page("bob@test", idx, 50, None);

        let s = screen_layout(
            Rect::new(0, 0, 80, 16),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(16),
        );
        let h = s.chat_inner.height as usize;
        scroll_chat_top(&mut app, &s);
        for _ in 0..30 {
            scroll_chat(&mut app, &s, h as isize);
            app.try_auto_load_more(Some(h));
        }
        // Потолок берём здесь, а не до прохода: назад он вчетверо больше
        // `max_lines`, и до прокрутки `reader_cap` ещё равен `max_lines`.
        assert_eq!(
            app.buffers.active().messages.len(),
            app.buffers.active().reader_cap(),
            "проход вверх не дошёл до потолка читателя — проверка ниже бессмысленна"
        );

        // Пришла самая свежая реплика. XMPP-слой записал её в базу, лента её
        // показала и тут же срезала: снизу приём закрыт потолком.
        put(&app, "bob@test", "z0", Direction::Incoming, 4_000_000_000);
        app.handle_xmpp_event(make_msg_event("z0", "bob@test"));
        let lost = !rows(&app, idx).iter().any(|l| l.contains("z0"));
        assert!(lost, "реплика осталась в буфере — потолок не достигнут, тест не о том");

        app.go_to_the_newest();

        let buf = app.buffers.active();
        let hits: Vec<&String> = buf.messages.iter().filter(|l| l.contains("z0")).collect();
        assert_eq!(
            hits.len(),
            1,
            "`End` из-под потолка не вернул самое свежее сообщение из базы \
             (в ленте строк с z0: {})",
            hits.len()
        );
        let last = buf.messages.last().cloned().unwrap_or_default();
        assert!(
            last.contains("z0"),
            "`End` вернул строку, но не поставил окно на неё: последняя {last:?}, \
             (len={}, scroll={}, cut={})",
            buf.messages.len(),
            buf.scroll,
            buf.cut
        );
        assert_eq!(
            buf.messages.len(),
            buf.max_lines,
            "окно у новых строк, а лента всё ещё раздута назад: len={}, потолок {}",
            buf.messages.len(),
            buf.max_lines
        );
    }

    /// Читатель сидит на самом верху ленты, буфер набит до лимита, архив
    /// локально кончился, а комната болтает. Каждое пришедшее сообщение
    /// дописывается снизу и тут же срезает строку сверху — ровно ту, которую
    /// человек читает. Панель обязана остаться полна, а читаемая строка —
    /// пережить чужие реплики.
    #[test]
    fn t_the_archive_head_a_reader_sits_on_survives_a_chatty_room() {
        use crate::app::scroll::{scroll_chat, scroll_chat_top};

        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.activate_buffer(idx);
        // 600 строк при лимите буфера в 500: локальный архив кончается, пока
        // читатель ещё идёт вверх, — дальше подгрузки нет и держаться надо
        // за то, что уже в окне.
        let hour = 3_600i64;
        for i in 0..600i64 {
            put(
                &app,
                "bob@test",
                &format!("a{i:05}"),
                Direction::Incoming,
                1_400_000_000 + i * hour,
            );
        }
        app.load_archive_page("bob@test", idx, 50, None);

        let s = screen_layout(
            Rect::new(0, 0, 80, 16),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(16),
        );
        let h = s.chat_inner.height as usize;
        scroll_chat_top(&mut app, &s);
        for _ in 0..40 {
            scroll_chat(&mut app, &s, h as isize);
            app.try_auto_load_more(Some(h));
        }
        scroll_chat_top(&mut app, &s);

        let anchor = {
            let buf = app.buffers.active();
            let (_, en) = buf.visible_window(h);
            buf.messages[en - 1].clone()
        };

        // Комната болтает, пока читатель в архиве: больше реплик, чем строк
        // буфера над окном.
        for k in 0..60 {
            app.handle_xmpp_event(make_msg_event(&format!("z{k:02}"), "bob@test"));
        }

        let buf = app.buffers.active();
        let (st, en) = buf.visible_window(h);
        assert!(
            en - st + 1 >= h,
            "приходящие сообщения съели панель: высоте {h} против {} строк \
             (len={}, scroll={}, cut={})",
            en - st,
            buf.messages.len(),
            buf.scroll,
            buf.cut
        );
        assert!(
            buf.messages[st..en].contains(&anchor),
            "читаемая строка {anchor:?} исчезла из окна, пока читатель её читал \
             (len={}, scroll={}, cut={})",
            buf.messages.len(),
            buf.scroll,
            buf.cut
        );
    }

    // -----------------------------------------------------------------------
    // 10. Перезапуск: последние написанные сообщения обязаны пережить его
    //
    // Полевой сценарий: контакт с уже выкачанным архивом, человек пишет
    // несколько сообщений, перезапускает клиента — и самых свежих строк в
    // ленте нет. Они лежат в SQLite (пишет их xmpp-слой сразу на отправке,
    // `store_message`), значит теряются на пути «база → буфер». Здесь
    // перебираются порядки, в которых лента могла быть заполнена до того, как
    // в неё посмотрели в базу: порядок приходов с сети никто не гарантирует.
    // -----------------------------------------------------------------------

    /// Приложение поверх УЖЕ существующей базы — это и есть перезапуск:
    /// процесс новый, буферы пустые, файл SQLite тот же.
    fn app_on(dir: &std::path::Path) -> App {
        let history = History::open_at(dir).expect("переоткрыть историю после перезапуска");
        let mut ui = UiConfig::default();
        ui.tab_bar.enabled = false;
        App::new(
            "me@test".into(),
            None,
            ui,
            Theme::edge(),
            false,
            Some(Arc::new(Mutex::new(history))),
        )
    }

    /// Прошлая сессия: старый разговор (его знает и серверный архив) и
    /// несколько самых свежих сообщений, написанных нами. Возвращает штампы
    /// последних — их и будем искать в ленте после перезапуска.
    fn seed_a_conversation(dir: &std::path::Path, now: i64) -> Vec<String> {
        let app = app_on(dir);
        for i in 0..4 {
            put(&app, "bob@test", &format!("old{i}"), Direction::Incoming, now - 400 + i);
        }
        for i in 0..3 {
            put(&app, "bob@test", &format!("fresh{i}"), Direction::Outgoing, now - 3 + i);
        }
        // xmpp-слой пишет строку в ту же секунду отправки, так что штампы
        // последних сообщений известны заранее.
        (0..3).map(|i| format!("fresh{i}")).collect()
    }

    fn has_body(lines: &[String], body: &str) -> bool {
        lines.iter().any(|l| l.ends_with(body))
    }

    /// Шаг 4 репро: разговор открыт кликом по ростеру (`activate_buffer`).
    #[test]
    fn t_a_restart_shows_the_last_written_messages_when_the_chat_is_opened() {
        let dir = TempDir::with_prefix("xmpp-tui-chain-reopen-").unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let fresh = seed_a_conversation(dir.path(), now);
        drop(app_on(dir.path()));

        let mut app = app_on(dir.path());
        let idx = app.buffers.get_or_create_chat("bob@test");
        app.activate_buffer(idx);

        let lines = rows(&app, idx);
        for body in &fresh {
            assert!(
                has_body(&lines, body),
                "после перезапуска в ленте нет «{body}» (всего строк {}, \
                 последние {:?})",
                lines.len(),
                lines.iter().rev().take(4).collect::<Vec<_>>()
            );
        }
        assert!(
            lines.iter().next_back().is_some_and(|l| l.ends_with("fresh2")),
            "лента кончается не самым свежим сообщением: {:?}",
            lines.last()
        );
    }

    /// Выкладка в закрытый разговор вкладку не заводит: строки остаются там, где
    /// им место (в базе), а буфер под них плодит открытие. Но когда человек до
    /// вкладки всё-таки доходит, локальный хвост обязан приехать целиком — раньше
    /// именно этот тест ловил случай, когда «пустой буфер» был единственным
    /// условием загрузки SQLite.
    #[test]
    fn t_the_local_tail_survives_an_archive_that_arrived_first() {
        let dir = TempDir::with_prefix("xmpp-tui-chain-racedb-").unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let fresh = seed_a_conversation(dir.path(), now);
        drop(app_on(dir.path()));

        let mut app = app_on(dir.path());
        let bob = "bob@test".parse::<Jid>().unwrap();
        // Сервер знает только старое: последние сообщения он ещё не заархивировал.
        for i in 0..4 {
            app.handle_xmpp_event(make_mam_msg(&bob, &format!("old{i}"), now - 400 + i));
        }
        assert!(
            app.buffers.find_by_jid("bob@test").is_none(),
            "выкладка в закрытый разговор завела вкладку"
        );
        let idx = app.buffers.get_or_create_chat("bob@test");
        app.activate_buffer(idx);

        let lines = rows(&app, idx);
        for body in &fresh {
            assert!(
                has_body(&lines, body),
                "архив приехал первым и вытеснил локальный хвост: в ленте нет \
                 «{body}», лента {lines:?}"
            );
        }
        // Строки выкладки доезжают из базы ровно по одному разу: событие о
        // закрытом разговоре их не рисует, открытие приносит их же из SQLite.
        assert_eq!(
            lines.iter().filter(|l| l.ends_with("old0")).count(),
            1,
            "выкладка dup: {lines:?}"
        );
    }

    /// Id станции уходит в `<origin-id>` и в `message_ids`, где служит ключом
    /// де-дупликации. XEP-0359 §2.1 требует уникальности «в области сущности,
    /// которая выдала id», а наша сущность живёт один запуск: без номера
    /// процесса второй запуск раздаёт прежние номера, и занявший номер
    /// сообщение не записывается вовсе (см.
    /// `test_reused_origin_id_does_not_swallow_another_message`).
    #[test]
    fn t_an_outgoing_id_names_the_process_that_minted_it() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let cmd_tx = app.cmd_tx.clone().expect("канал команд");
        for i in 0..3 {
            handle_command(
                &format!("/msg bob@test свежее{i}"),
                &mut app,
                &cmd_tx,
            );
        }
        let ids: Vec<String> = drain_commands(&mut cmd_rx)
            .into_iter()
            .filter_map(|cmd| match cmd {
                XmppCommand::SendMessage { id, .. } => id,
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 3, "три отправки — три команды");
        let pid = std::process::id().to_string();
        for id in &ids {
            assert!(
                id.split('-').any(|part| part == pid),
                "id «{id}» не называет процесс: после перезапуска счётчик \
                 выдаст его повторно, и сообщение потеряется"
            );
        }
    }

    /// Собственная архивная копия (carbon/MAM) больше не заводит вкладку: её
    /// место в базе. Разговор создаёт открытие — и при открытии локальный хвост
    /// обязан приехать целиком, как и в тесте про выкладку, приехавшую первой.
    #[test]
    fn t_our_own_archived_copy_does_not_open_a_tab_and_the_local_tail_loads_on_open() {
        let dir = TempDir::with_prefix("xmpp-tui-chain-own-").unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let fresh = seed_a_conversation(dir.path(), now);
        drop(app_on(dir.path()));

        let mut app = app_on(dir.path());
        // Первая станция о контакте — наша собственная копия из архива.
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: "bob@test".parse::<Jid>().unwrap(),
            body: "old-copy".into(),
            stamp: Some(now - 401),
        });
        assert!(
            app.buffers.find_by_jid("bob@test").is_none(),
            "собственная архивная копия завела вкладку"
        );

        let idx = app.buffers.get_or_create_chat("bob@test");
        app.activate_buffer(idx);

        let lines = rows(&app, idx);
        for body in &fresh {
            assert!(
                has_body(&lines, body),
                "разговор открыли вручную, и локальный хвост в него не приехал: \
                 нет «{body}», лента {lines:?}"
            );
        }
    }

    /// Открытие буфера на ЖИРНОЙ базе с подтверждёнными пустотами обязано
    /// укладываться в потолок времени.
    ///
    /// Это граница Ш18: «клиент перестаёт рисовать сразу после `/open`» —
    /// userspace-цикл на одном ядре с нулём системных вызовов (ни `strace`, ни
    /// вайды против него бесполезны). Триггером оказалось накопленное
    /// состояние, а не сама команда: 99+ строк одного разговора и непустая
    /// `mam_gaps`. Здесь воспроизводится ровно та форма: 99 строк целевого
    /// разговора с дырами ~3 суток, 23 строки посторонних, 49 подтверждённых
    /// пустот и гигантская реплика в 131 КиБ самой свежей строкой — чтобы она
    /// гарантированно попала и в первую страницу, и в видимое окно.
    ///
    /// Замер 2026-12-25 (один тест, `--exact --nocapture`): вся цепочка —
    /// раскладка, `activate_buffer`, метки дыр, страница архива, перенос ленты,
    /// видимое окно, автодозагрузка и полный кадр настоящим `ui` — 0,48 с
    /// (худший шаг, кадр, 0,32 с). Вечный цикл, который вешает боевого клиента,
    /// живёт НЕ в этой цепочке; тест остаётся как граница двух сортов: шаг
    /// дольше потолка — это регрессия по времени, а шаг, который не кончается,
    /// не даст завершиться всему прогону (watchdog печатает имя замершего шага и
    /// выходит кодом 97 — иначе зависший тест молча вешает `cargo test`).
    ///
    /// Потолки НЕ обещают «ровно столько»: в общем параллельном наборе те же
    /// шаги замерялись 1,24 с (перенос) и 2,10 с (кадр) — в 7–8 раз дороже
    /// изолированного замера, потому что debug-сборка делит ядра со всеми
    /// остальными тестами. Ассерт, натянутый на изолированный замер, краснел бы
    /// от конкуренции за CPU и перестал бы отличать регрессию от шума — ровно
    /// тот класс врущего оракула, из-за которого переписывались Ш11 и Ш18b.
    /// Отсюда запас ×3 от худшего наблюдения (шаги 12 с, цепочка 30 с): вечный
    /// цикл не укладывается ни в какой потолок, а регрессия на порядок —
    /// укладывается.
    #[test]
    fn test_открытие_буфера_на_жирной_базе_с_пустотами_в_потолке_времени() {
        use crate::ui::screen_layout;
        use std::io::Write as _;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        static STAGE: AtomicUsize = AtomicUsize::new(0);
        const STAGES: [&str; 8] = [
            "раскладка",
            "activate_buffer",
            "render_gap_markers",
            "загрузка страниц",
            "перенос ленты",
            "окно видимого",
            "попытка дозагрузиться",
            "полный кадр настоящим рендерером",
        ];
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            let i = STAGE.load(Ordering::Relaxed);
            println!(
                "Ш18: ВИСНУЛО на шаге {} ({})",
                i,
                STAGES.get(i).copied().unwrap_or("?")
            );
            std::io::stdout().flush().ok();
            std::process::exit(97);
        });

        let day = 86_400i64;
        let base = 1_700_000_000i64;
        let (mut app, _dir) = app_with_history();
        let idx = setup_buffer_no_mam(&mut app, "bob@test");
        // 99 строк целевого разговора с дырами ~3 суток: ровно та картина,
        // которую оставляет прогон, проживший несколько недель с `/mam history`.
        let step = (300 * day) / 99;
        let mut marks = Vec::with_capacity(99);
        for i in 0..99i64 {
            let ts = base + i * step;
            marks.push(ts);
            put(&app, "bob@test", &format!("строка {i:03}"), Direction::Incoming, ts);
        }
        // Посторонние разговоры — база прогона никогда не бывает однотактовой.
        for i in 0..23i64 {
            put(
                &app,
                "alice@test",
                &format!("посторонняя {i}"),
                Direction::Incoming,
                base + i * day,
            );
        }
        // Подтверждённые пустоты — обязательная часть триггера: по одной в
        // каждую вторую дыру, ни одна не сливается (между ними живые строки).
        {
            let h = app.history.as_ref().unwrap().lock().unwrap();
            for k in (0..98usize).step_by(2) {
                h.record_mam_gap("bob@test", marks[k] + 60, marks[k + 1] - 60)
                    .unwrap();
            }
            println!(
                "Ш18: пустот в базе {}",
                h.mam_gaps("bob@test").unwrap().len()
            );
        }
        // Гигант — САМОЙ СВЕЖЕЙ строкой, чтобы наверняка попасть и в первую
        // страницу, и в видимое окно (то самое «ГИГАНТ-ПАРТИЯ» из П.3).
        put(
            &app,
            "bob@test",
            &format!("ГИГАНТ-ПАРТИЯ {}", "ы".repeat(65_515)),
            Direction::Incoming,
            base + 400 * day,
        );
        println!("Ш18: база наполнена, строк в буфере {}", rows(&app, idx).len());
        std::io::stdout().flush().ok();

        macro_rules! stage {
            ($n:expr) => {{
                STAGE.store($n, Ordering::Relaxed);
                Instant::now()
            }};
        }
        macro_rules! done {
            ($n:expr, $t:expr, $($arg:tt)*) => {{
                let el = $t.elapsed();
                println!(
                    "шаг {} ({}) — {:?} {}",
                    $n,
                    STAGES[$n],
                    el,
                    format_args!($($arg)*)
                );
                std::io::stdout().flush().ok();
                assert!(
                    el < Duration::from_secs(12),
                    "шаг {} ({}) шёл {:?} при потолке 12 с — это регрессия Ш18: \
                     userspace-цикл не делает системных вызовов и не гребуется \
                     ни на каком шаге цепочки `/open`",
                    $n,
                    STAGES[$n],
                    el
                );
            }};
        }

        let t_all = Instant::now();
        let t = stage!(0);
        let s = screen_layout(
            ratatui::layout::Rect::new(0, 0, 140, 40),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(40),
        );
        done!(0, t, "chat_inner {}x{}", s.chat_inner.width, s.chat_inner.height);

        let t = stage!(1);
        app.activate_buffer(idx);
        let lines = rows(&app, idx);
        done!(1, t, "строк в ленте {}", lines.len());

        let h = s.chat_inner.height as usize;
        let t = stage!(2);
        app.render_gap_markers(idx, "bob@test");
        let markers = rows(&app, idx)
            .iter()
            .filter(|l| l.starts_with(crate::buffer::GAP_MARKER_PREFIX))
            .count();
        done!(2, t, "меток дыр {markers}");
        assert!(
            markers > 0,
            "на базе с подтверждёнными пустотами меток дыр в ленте нет ни одной"
        );

        let t = stage!(3);
        app.load_archive_page("bob@test", idx, 50, None);
        done!(3, t, "строк после страницы {}", rows(&app, idx).len());

        let t = stage!(4);
        let mut total = 0usize;
        for line in rows(&app, idx).iter() {
            total += crate::wrap::wrap_lines(
                std::slice::from_ref(&ratatui::text::Line::from(line.as_str())),
                100,
            )
            .len();
        }
        done!(4, t, "строк переноса {total}");

        let t = stage!(5);
        let (st, en) = app.buffers.active().visible_window(h);
        done!(5, t, "окно {st}..{en}");

        let t = stage!(6);
        for _ in 0..5 {
            app.try_auto_load_more(Some(h));
        }
        done!(6, t, "строк после дозагрузки {}", rows(&app, idx).len());

        // Шаг 7 — полный кадр настоящим рендерером (`ui`), а не только
        // переносчиком: Ш18 исключил перенос, но не разметку маркеров дыры и
        // гиганта внутри видимого окна.
        let t = stage!(7);
        let mut terminal = ratatui::Terminal::new(TestBackend::new(140, 40)).unwrap();
        terminal.draw(|f| crate::ui::ui(f, &app)).unwrap();
        done!(7, t, "кадр: {} строк", frame_rows(&terminal).len());

        let total = t_all.elapsed();
        println!("вся цепочка /open — {total:?}");
        assert!(
            total < Duration::from_secs(30),
            "вся цепочка `/open` заняла {total:?} при потолке 30 с — Ш18"
        );
    }
}
