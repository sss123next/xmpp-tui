use crate::test_harness::*;
use tempfile::TempDir;

    #[test]
    fn test_mam_finished_engine_delegation() {
        let mut app = make_app();
        let jid: Jid = "bob@example.org".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("bob@example.org");
        app.activate_buffer(buf_idx);

        // Запускаем SyncAll через engine
        let result = app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1, "SyncAll → 1 команда");

        // MamFinished с cursor → engine продолжает RSM
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid.clone()),
            rsm_after: Some("cursor-1".into()),
            rsm_first: None,
            stable: true,
        });
        // Команда отправилась через cmd_tx (но его нет в тесте — проверяем, что не упало)
    }


    #[test]
    fn test_mam_finished_incomplete_sends_next_request() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.activate(idx);
        app.buffers.push_message(idx, "only one".into());
        app.buffers.buffers[idx].oldest_stamp = Some(1_000_000);

        // Запускаем expand через engine (а не через app.mam_expanding)
        let jid: Jid = "friend@example.org".parse().unwrap();
        let result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 990_000,
            oldest: 1_000_000,
            groupchat: false,
        });
        assert!(
            !result.commands.is_empty(),
            "Expand должен выдать RequestMam"
        );

        // MamFinished с target=None (не относится к expand-сессии)
        // → не должно ничего сломать
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: None,
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });

        // Сессия expand всё ещё активна
        assert!(
            app.mam_engine.is_expanding("friend@example.org"),
            "expand-сессия не должна сброситься от MamFinished с target=None"
        );
        // …и не выстрелила лишним запросом: чужой fin не кормит cmd_tx, иначе
        // движок попросил бы страницу, о которую его только что не спрашивали.
        assert!(
            cmd_rx.try_recv().is_err(),
            "MamFinished с target=None не должен ставить команду в очередь"
        );
    }


    #[test]
    fn test_try_auto_load_more_not_near_top() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.activate(idx);
        for i in 0..20 {
            app.buffers.push_message(idx, format!("msg {i}"));
        }
        app.buffers.buffers[idx].scroll = 10;
        app.try_auto_load_more(Some(5));
        assert!(
            !app.mam_engine.is_expanding("friend@example.org"),
            "скролл далеко от верха → без действия"
        );
    }


    #[test]
    fn test_try_auto_load_more_no_jid() {
        let mut app = make_app();
        let idx = app.buffers.active; // Status — без jid
        app.buffers.push_message(idx, "msg".into());
        app.buffers.buffers[idx].scroll = 0;
        app.try_auto_load_more(Some(30));
        // Status buffer has no JID, so no JID available for engine check
        // Just ensure no crash
    }


    #[test]
    fn test_try_auto_load_more_requests_older_page() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.activate(idx);
        app.buffers.push_message(idx, "only one".into());
        // oldest_stamp задан — за ним следует страница «старше этой метки».
        app.buffers.buffers[idx].oldest_stamp = Some(1_000_000);

        app.try_auto_load_more(Some(30));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                XmppCommand::RequestMam {
                    start: None,
                    end: Some(1_000_000),
                    ..
                }
            )),
            "конец локальной истории = одна страница Older до oldest_stamp; \
             окно в несколько дней за серверную дыру не перепрыгнет: {cmds:?}"
        );
        assert!(
            !app.mam_engine.is_expanding("friend@example.org"),
            "Expand-окно на пустом месте не запускается"
        );
    }


    #[test]
    fn test_activate_buffer_loads_history() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-test-activate-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // Вставляем тестовые сообщения
        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@example.org",
                "friend@example.org",
                "hello from history",
                history::Direction::Incoming,
                1_000_000,
                &[MessageId::new("hist-1", IdKind::Origin)],
            )
            .expect("insert OK");
            h.insert_with_ids(
                "me@example.org",
                "friend@example.org",
                "second message",
                history::Direction::Incoming,
                1_000_001,
                &[MessageId::new("hist-2", IdKind::Origin)],
            )
            .expect("insert OK");
        }

        let mut app = App::new(
            "me@example.org".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        // Выключаем tab_bar для тестов
        app.ui.tab_bar.enabled = false;

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        assert!(
            app.buffers.buffers[idx].messages.is_empty(),
            "буфер пока пуст"
        );

        app.activate_buffer(idx);

        // После активации сообщения из истории должны быть загружены
        assert!(
            !app.buffers.buffers[idx].messages.is_empty(),
            "история загружена в буфер"
        );
        let msgs = &app.buffers.buffers[idx].messages;
        assert!(
            msgs.iter().any(|m| m.contains("hello from history")),
            "первое сообщение истории: {msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("second message")),
            "второе сообщение истории: {msgs:?}"
        );
    }


    #[test]
    fn test_activate_buffer_requests_mam_if_still_empty() {
        use crate::history::History;

        let dir = TempDir::with_prefix("xmpp-tui-test-mam-empty-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));
        // Пустая история — нет сообщений для friend@example.org

        let mut app = App::new(
            "me@example.org".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "пустой буфер после истории → запрос MAM: {cmds:?}"
        );
    }


    #[test]
    fn test_activate_buffer_non_empty_does_not_load_history() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-test-nonempty-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // Вставляем сообщение в историю
        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@example.org",
                "friend@example.org",
                "should not load",
                history::Direction::Incoming,
                1_000_000,
                &[MessageId::new("no-load", IdKind::Origin)],
            )
            .expect("insert OK");
        }

        let mut app = App::new(
            "me@example.org".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        // Заранее наполняем буфер — история подгружаться НЕ должна
        app.buffers.push_message(idx, "existing message".into());
        app.activate_buffer(idx);

        let msgs = &app.buffers.buffers[idx].messages;
        // Теперь история грузится всегда. В буфере должно быть и existing,
        // и сообщение из SQLite (дедуп по direction+body не должен их путать).
        assert_eq!(msgs.len(), 2, "и existing, и история загружены");
        assert!(
            msgs.iter().any(|m| m.contains("existing message")),
            "original message preserved: {:?}",
            msgs
        );
        assert!(
            msgs.iter().any(|m| m.contains("should not load")),
            "history message also loaded: {:?}",
            msgs
        );
    }


    #[test]
    fn test_load_history_if_empty_loads_messages() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-test-load-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@example.org",
                "friend@example.org",
                "loaded message",
                history::Direction::Incoming,
                1_000_000,
                &[MessageId::new("load-1", IdKind::Origin)],
            )
            .expect("insert OK");
        }

        let mut app = App::new(
            "me@example.org".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        assert!(app.buffers.buffers[idx].messages.is_empty());

        app.load_history_if_empty(idx);
        assert!(
            !app.buffers.buffers[idx].messages.is_empty(),
            "история загружена"
        );
        assert!(
            app.buffers.buffers[idx]
                .messages
                .iter()
                .any(|m| m.contains("loaded message")),
            "сообщение из истории: {:?}",
            app.buffers.buffers[idx].messages
        );
    }


    #[test]
    fn test_load_history_if_empty_skips_non_empty_buffer() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-test-skip-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@example.org",
                "friend@example.org",
                "should be skipped",
                history::Direction::Incoming,
                1_000_000,
                &[MessageId::new("skip-1", IdKind::Origin)],
            )
            .expect("insert OK");
        }

        let mut app = App::new(
            "me@example.org".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.push_message(idx, "already here".into());

        app.load_history_if_empty(idx);
        assert_eq!(
            app.buffers.buffers[idx].messages.len(),
            1,
            "непустой буфер не трогаем"
        );
        assert!(app.buffers.buffers[idx].messages[0].contains("already here"));
    }


    #[test]
    fn test_simulation_mam_message_lands_in_correct_buffer() {
        let mut app = make_app();

        // Создаём буфер для контакта
        let buf_idx = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(buf_idx);

        // Симулируем MAM-сообщение: XmppEvent::Message с stamp != None
        // (именно так MAM-сообщения приходят из extract_mam_forwarded)
        let from = Jid::from_str("alice@example.org/resource").unwrap();
        let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "hello from MAM".into(),
        );
        let mam_stamp = 1_700_000_000i64; // некий timestamp

        app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(mam_stamp)));

        // Сообщение должно быть в буфере alice
        let alice_buf = app
            .buffers
            .find_by_jid("alice@example.org")
            .expect("buffer for alice should exist");
        let last_msg = app.buffers.buffers[alice_buf].messages.last().unwrap();
        assert!(
            last_msg.contains("hello from MAM"),
            "MAM-сообщение должно быть в буфере: {last_msg}"
        );

        // oldest_stamp должен обновиться
        let buf = &app.buffers.buffers[alice_buf];
        assert_eq!(
            buf.oldest_stamp,
            Some(mam_stamp),
            "oldest_stamp должен быть {mam_stamp}, got: {:?}",
            buf.oldest_stamp
        );
    }


    #[test]
    fn test_simulation_mam_fillgaps_sends_request() {
        let mut app = make_app();

        let buf_idx = app.buffers.get_or_create_chat("bob@example.org");
        app.activate_buffer(buf_idx);
        // oldest_stamp — близко к now, чтобы получился ровно 1 сегмент
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        app.buffers.buffers[buf_idx].oldest_stamp = Some(now - 1000);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx);

        let cmds = drain_commands(&mut cmd_rx);
        let mam_cmd = mam_requests(&cmds).first().copied();
        assert!(
            mam_cmd.is_some(),
            "/mam fillgaps должен отправить RequestMam: {cmds:?}"
        );

        if let Some(XmppCommand::RequestMam {
            to,
            max,
            start,
            end,
            groupchat,
            no_with_filter: _,
            rsm_before,
            rsm_after: _,
        }) = mam_cmd
        {
            assert_eq!(to.to_string(), "bob@example.org");
            assert_eq!(*max, 50);
            // Единственный сегмент: от now-86400 до now
            assert_eq!(
                rsm_before.as_deref(),
                Some(""),
                "окно сегмента спрашивается backward-ходом (пустой <before/>): без него \
                 сервер вправе начать с древнейшей строки окна и оставить остаток за \
                 спиной курсора (см. t_первая_страница_сегмента_идёт_backward_с_пустым_before)"
            );
            let start_ts = start.expect("start должен быть Some (now - 1 day)");
            let end_ts = end.expect("end должен быть Some (now)");
            assert!(
                start_ts >= 1_790_000_000i64,
                "start (={start_ts}) должен быть около now - 1 day (>=1790000000)"
            );
            assert!(end_ts > start_ts, "end={end_ts} > start={start_ts}");
            assert!(
                end_ts - start_ts <= 86400,
                "сегмент должен быть ≤ 1 дня, разница={}",
                end_ts - start_ts
            );
            assert!(!groupchat);
        }

        // Проверяем сообщение в буфере
        let active = app.buffers.active().messages.join("\n");
        assert!(
            active.contains("Запрашиваю пропущенные сообщения"),
            "активный буфер после /mam fillgaps: {active}"
        );

        // Повторный вызов тоже отправляет запрос (guard убран)
        let (cmd_tx2, mut cmd_rx2) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx2);
        let cmds2 = drain_commands(&mut cmd_rx2);
        assert!(
            !mam_requests(&cmds2).is_empty(),
            "повторный /mam fillgaps должен отправить запрос: {cmds2:?}"
        );

        // MamFinished для того же JID снимает блокировку (единственный сегмент завершён)
        let bob_jid = Jid::from_str("bob@example.org").ok();
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: bob_jid,
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(
            !app.mam_engine.is_filling("bob@example.org"),
            "MamFinished очищает fill-сессию"
        );

        // После подтверждённой пустоты `/mam fillgaps` молчит (П.4: сервер уже
        // ответил на этот вопрос), а `--force` переспрашивает — иначе флаг был
        // бы декларацией о намерениях.
        let (cmd_tx3, mut cmd_rx3) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx3);
        let cmds3 = drain_commands(&mut cmd_rx3);
        assert!(
            mam_requests(&cmds3).is_empty(),
            "подтверждённо пустой сегмент нельзя переспрашивать без --force: {cmds3:?}"
        );
        let active = app.buffers.active().messages.join("\n");
        assert!(
            active.contains("подтверждал пустоту"),
            "молчание надо объяснить: {active}"
        );

        let (cmd_tx4, mut cmd_rx4) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps --force", &mut app, &cmd_tx4);
        let cmds4 = drain_commands(&mut cmd_rx4);
        assert!(
            !mam_requests(&cmds4).is_empty(),
            "`--force` обязан переспросить подтверждённую пустоту: {cmds4:?}"
        );
    }

    /// П.5: `/mam fillgaps` из клада контакта остаётся его разговором. До
    /// правки сегменты личного gap-fill шли без `with`-фильтра, и сервер
    /// приносил реплики контактов, которых в этом разговоре никогда не было
    /// (замер 2026-12-23 на ejabberd 26.09 — `/tmp/xmpp-srv/p5/run-diag`).
    #[test]
    fn test_заполнение_пропусков_не_тронет_чужие_контакты() {
        let mut app = make_app();
        let peer = app.buffers.get_or_create_chat("peer@localhost");
        let other = app.buffers.get_or_create_chat("other@localhost");
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        for idx in [peer, other] {
            app.buffers.push_message(idx, "реплика разговора".into());
            app.buffers.buffers[idx].oldest_stamp = Some(now - 3 * 86_400);
        }
        app.activate_buffer(peer);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        let reqs = mam_requests(&cmds);
        assert!(!reqs.is_empty(), "/mam fillgaps обязан что-то отправить: {cmds:?}");
        for case in reqs {
            if let XmppCommand::RequestMam { to, no_with_filter, .. } = case {
                assert_eq!(
                    to.to_string(),
                    "peer@localhost",
                    "запрос архива ушёл не в тот разговор: {cmds:?}"
                );
                assert!(
                    !no_with_filter,
                    "личный архив без `with` — это запрос всей ленты за интервал: {case:?}"
                );
            }
        }
    }

    /// П.5: из служебной вкладки команда просит архив у всех целей, но
    /// по одному запросу на цель — не «одним неадресным запросом на всех».
    #[test]
    fn test_глобальное_заполнение_идёт_по_одному_запросу_на_контакт() {
        let mut app = make_app();
        let a = app.buffers.get_or_create_chat("peer@localhost");
        let b = app.buffers.get_or_create_chat("other@localhost");
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        for idx in [a, b] {
            app.buffers.buffers[idx].oldest_stamp = Some(now - 3 * 86_400);
            app.buffers.push_message(idx, "реплика разговора".into());
        }
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|buf| buf.kind == crate::buffer::BufferKind::Status)
            .expect("Status-кладка есть всегда");
        app.activate_buffer(status);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        let targets: Vec<String> = mam_requests(&cmds)
            .iter()
            .filter_map(|c| match c {
                XmppCommand::RequestMam { to, .. } => Some(to.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            targets.len(),
            2,
            "по одному запросу на контакт, получено {targets:?}: {cmds:?}"
        );
        assert!(
            targets.iter().any(|t| t == "peer@localhost")
                && targets.iter().any(|t| t == "other@localhost"),
            "обе цели должны быть запрошены, получено {targets:?}"
        );
    }

    /// `--all` просит подтверждения: первый запуск только взводит флаг и
    /// объясняет, что делать, повтор — выгружает.
    #[test]
    fn test_глобальная_выкадка_спрашивает_подтверждение() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("peer@localhost");
        app.buffers.get_or_create_chat("other@localhost");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        handle_command("/mam history --all", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            mam_requests(&cmds).is_empty(),
            "первый запуск обязан только спросить, получено {cmds:?}"
        );
        let text = app
            .buffers
            .buffers
            .iter()
            .map(|b| b.messages.join("\n"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Полная синхронизация архива") && text.contains("ещё раз"),
            "первый запуск обязан назвать цену и способ подтверждения: {text}"
        );

        handle_command("/mam history --all", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            !mam_requests(&cmds).is_empty(),
            "повтор команды обязан выгрузить, получено {cmds:?}"
        );
    }

    /// П.5: сессии gap-fill живут по адресу цели, поэтому продолжение
    /// разговора не уезжает в чужой буфер: после финиша первого контакта
    /// следующий сегмент обязан принадлежать ему же.
    #[test]
    fn test_сегменты_одного_контакта_не_перепутаются_с_чужими() {
        let mut app = make_app();
        let a = app.buffers.get_or_create_chat("peer@localhost");
        let b = app.buffers.get_or_create_chat("other@localhost");
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        for idx in [a, b] {
            app.buffers.buffers[idx].oldest_stamp = Some(now - 3 * 86_400);
            app.buffers.push_message(idx, "реплика разговора".into());
        }
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|buf| buf.kind == crate::buffer::BufferKind::Status)
            .expect("Status-кладка есть всегда");
        app.activate_buffer(status);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx.clone());
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let first = drain_commands(&mut cmd_rx);
        assert_eq!(
            mam_requests(&first).len(),
            2,
            "первый раунд — по запросу на каждую цель: {first:?}"
        );

        // С П.20 продолжение ведёт провод: вместе с первой станцией ему
        // уезжает и план (`StartMamWalk`), а App обязан молчать, пока обход
        // жив. Значит адрес следующего сегмента проверяем по плану, а по
        // каналу — что дубляжа нет.
        let peer: Jid = "peer@localhost".parse().unwrap();
        let plan = first
            .iter()
            .find_map(|c| match c {
                XmppCommand::StartMamWalk { to, walker, .. }
                    if to.to_bare() == peer.to_bare() =>
                {
                    Some(walker.clone())
                }
                _ => None,
            })
            .expect("обход peer обязан уйти на провод вместе с планом");
        let (station, _progress) = plan
            .clone()
            .next_segment(&peer)
            .expect("у peer остались несошедшие сегменты — продолжение обязано быть");
        match station {
            XmppCommand::RequestMam { to, .. } => assert_eq!(
                to.to_bare().to_string(),
                "peer@localhost",
                "продолжение чужого разговора уехало не по адресу: {to}"
            ),
            other => panic!("следующая станция обхода — не запрос архива: {other:?}"),
        }

        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(Jid::from_str("peer@localhost").unwrap()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        let next = drain_commands(&mut cmd_rx);
        assert!(
            next.iter().all(|c| !matches!(c, XmppCommand::RequestMam { .. })),
            "пока провод ведёт обход, его страницы не имеют права уезжать
             от App отдельно от плана: {next:?}"
        );
    }

    /// П.20: обрыв соединения снимает проводные обходы. Реестр XMPP-задачи
    /// умирает вместе с соединением, а App, оставивший старые ключи, вечно
    /// глушил бы продолжения движка по этим контактам.
    #[test]
    fn test_обрыв_соединения_снимает_проводные_обходы() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("bob@example.org");
        app.activate_buffer(idx);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        app.buffers.buffers[idx].oldest_stamp = Some(now - 3 * 86_400);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx.clone());
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            matches!(cmds.first(), Some(XmppCommand::StartMamWalk { .. })),
            "заполнение обязано уйти на провод обходом: {cmds:?}"
        );
        assert!(
            app.mam_walks.contains("bob@example.org"),
            "обход обязан быть записан: {:?}",
            app.mam_walks
        );

        app.handle_xmpp_event(XmppEvent::Disconnected("con gone".into()));
        assert!(
            app.mam_walks.is_empty(),
            "после обрыва проводить некому: {:?}",
            app.mam_walks
        );

        // Движок снова хозяин: следующий поход обязан уйти, а не быть заглушённым.
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let again = drain_commands(&mut cmd_rx);
        assert!(
            !mam_requests(&again).is_empty(),
            "после обрыва запрос движка обязан дойти до провода: {again:?}"
        );
    }

    /// П.20: одиночная страница (`/mam history`) поверх живого похода снимает
    /// автомат с провода — иначе он продолжал бы листать архив по прежнему
    /// плану, который никто не ждёт. Отмена обязана уйти раньше страницы.
    #[test]
    fn test_одиночная_страница_снимает_живой_обход() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("bob@example.org");
        app.activate_buffer(idx);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        app.buffers.buffers[idx].oldest_stamp = Some(now - 3 * 86_400);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx.clone());
        handle_command("/mam fillgaps", &mut app, &cmd_tx);
        let armed = drain_commands(&mut cmd_rx);
        assert!(
            matches!(armed.first(), Some(XmppCommand::StartMamWalk { .. })),
            "нет живого обхода — нечего и снимать: {armed:?}"
        );

        handle_command("/mam history", &mut app, &cmd_tx);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            matches!(
                cmds.first(),
                Some(XmppCommand::CancelMamWalk { jid }) if jid == "bob@example.org"
            ),
            "отмена прежнего обхода обязана идти первой: {cmds:?}"
        );
        assert!(
            !mam_requests(&cmds).is_empty(),
            "страница всё равно должна уйти: {cmds:?}"
        );
        assert!(
            app.mam_walks.is_empty(),
            "обход снят, висячего ключа быть не должно: {:?}",
            app.mam_walks
        );
    }


    #[test]
    fn test_simulation_mam_dedup_same_message_twice() {
        let mut app = make_app();

        // Создаём буфер для контакта
        let buf_idx = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(buf_idx);

        // Первое MAM-сообщение
        let from = Jid::from_str("alice@example.org/res").unwrap();
        let mut msg1 = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg1.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "first MAM msg".into(),
        );
        app.handle_xmpp_event(XmppEvent::Message(
            msg1,
            from.clone(),
            Some(1_700_000_000i64),
        ));

        // Второе MAM-сообщение (другое тело, другой timestamp)
        let mut msg2 = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg2.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "second MAM msg".into(),
        );
        app.handle_xmpp_event(XmppEvent::Message(msg2, from, Some(1_700_000_001i64)));

        let alice_buf = app.buffers.find_by_jid("alice@example.org").unwrap();
        let msgs = &app.buffers.buffers[alice_buf].messages;
        assert_eq!(msgs.len(), 2, "должно быть 2 разных MAM-сообщения");

        assert!(msgs.iter().any(|m| m.contains("first MAM msg")));
        assert!(msgs.iter().any(|m| m.contains("second MAM msg")));

        // oldest_stamp должен быть наименьшим
        assert_eq!(
            app.buffers.buffers[alice_buf].oldest_stamp,
            Some(1_700_000_000i64)
        );
    }


    #[test]
    fn test_expand_does_not_lose_most_recent_message() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let jid = "friend@example.org";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.activate_buffer(buf_idx);

        // Шаг 1: Latest MAM — 5 сообщений с Dec 13 timestamps
        // Используем «ранний Dec 13» (now - 7d ... now)
        let now = 1_738_368_000i64; // ~2025-02-01 — любая стабильная дата
        let oldest_latest = now - 300; // 5 минут интервал
        for i in 0..5 {
            let ts = oldest_latest + i as i64 * 60;
            let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("Latest msg {i}"),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(ts)));
        }
        // MamFinished для Latest
        let target = xmpp_parsers::jid::Jid::from_str(jid).ok();
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: target.clone(),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });

        // oldest_stamp = самый старый Latest
        app.buffers.buffers[buf_idx].oldest_stamp = Some(oldest_latest);

        // Проверяем базовое состояние
        let buf = &app.buffers.buffers[buf_idx];
        let data_msgs: Vec<&str> = buf
            .messages
            .iter()
            .map(|s| s.as_str())
            .filter(|s| !s.starts_with('✓') && !s.starts_with('→'))
            .collect();
        assert_eq!(data_msgs.len(), 5, "после Latest 5 data сообщений");
        assert!(
            data_msgs.last().unwrap().contains("Latest msg 4"),
            "последнее = Latest msg 4: {}",
            data_msgs.last().unwrap()
        );

        // Шаг 2: Expand запускаем напрямую движком. Жест вверх теперь
        // просит страницу Older — сегментное разматывание дыр остаётся
        // работой самого движка (ветка локального разрыва и `/mam`), а не
        // конца локальной истории.
        let expand = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: target.clone().unwrap(),
            newest: oldest_latest - 7 * 86_400,
            oldest: oldest_latest,
            groupchat: false,
        });
        assert!(
            !expand.commands.is_empty(),
            "Expand обязан запросить первый сегмент"
        );
        assert!(
            app.mam_engine.is_expanding(jid),
            "должен запуститься Expand"
        );

        // Шаг 3: 7 сегментов Expand, каждый со своими сообщениями
        let seg_count = 7;
        for seg_idx in 0..seg_count {
            let seg_start = oldest_latest - (seg_count - seg_idx) as i64 * 86400;
            let _seg_end = oldest_latest - (seg_count - 1 - seg_idx) as i64 * 86400;

            // По 3 сообщения на сегмент (все < page_size)
            for msg_in_seg in 0..3 {
                let ts = seg_start + msg_in_seg as i64 * 3600;
                let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
                let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
                msg.bodies.insert(
                    xmpp_parsers::message::Lang::default(),
                    format!("Seg{seg_idx} msg{msg_in_seg}"),
                );
                app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(ts)));
            }
            // MamFinished для ЭТОГО сегмента
            // Первые 6 сегментов — complete:true (без RSM-продолжения)
            // Последний — тоже complete:true (но триггерит финиш сессии)
            app.handle_xmpp_event(XmppEvent::MamFinished {
                complete: true,
                target: target.clone(),
                rsm_after: None,
                rsm_first: None,
                stable: true,
            });
        }

        // Шаг 4: Проверяем что последнее ДАННОЕ сообщение — самое новое Latest
        let buf = &app.buffers.buffers[buf_idx];
        eprintln!(
            "\nПосле 7 сегментов Expand: {} сообщений",
            buf.messages.len()
        );
        for (i, m) in buf.messages.iter().enumerate() {
            eprintln!("  [{i}] stamp={:?} {m}", buf.stamps.get(i));
        }

        let data_msgs: Vec<&str> = buf
            .messages
            .iter()
            .map(|s| s.as_str())
            .filter(|s| !s.starts_with('✓') && !s.starts_with('→'))
            .collect();
        let last_data = data_msgs.last().unwrap();
        assert!(
            last_data.contains("Latest msg 4"),
            "последнее данное = Latest msg 4, а оно: {last_data}"
        );

        // stamps строго по возрастанию
        let real_stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..real_stamps.len() {
            assert!(
                real_stamps[i - 1] <= real_stamps[i],
                "stamps должны по возрастанию: {} > {} at index {}",
                real_stamps[i - 1],
                real_stamps[i],
                i
            );
        }
    }


    #[test]
    fn test_double_scroll_keeps_ordering() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let jid = "friend@example.org";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.activate_buffer(buf_idx);

        // Latest: 5 сообщений
        let now = 1_738_368_000i64;
        let oldest_latest = now - 300;
        for i in 0..5 {
            let ts = oldest_latest + i as i64 * 60;
            let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("Latest msg {i}"),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(ts)));
        }
        let target = xmpp_parsers::jid::Jid::from_str(jid).ok();
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: target.clone(),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        app.buffers.buffers[buf_idx].oldest_stamp = Some(oldest_latest);

        // Expand 1: 3 сегмента
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(30));
        for seg_idx in 0..3 {
            let seg_start = oldest_latest - (3 - seg_idx) as i64 * 86400;
            for mi in 0..2 {
                let ts = seg_start + mi as i64 * 3600;
                let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
                let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
                msg.bodies.insert(
                    xmpp_parsers::message::Lang::default(),
                    format!("Expand1 seg{seg_idx} msg{mi}"),
                );
                app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(ts)));
            }
            app.handle_xmpp_event(XmppEvent::MamFinished {
                complete: true,
                target: target.clone(),
                rsm_after: None,
                rsm_first: None,
                stable: true,
            });
        }

        // Expand 2: ещё 3 сегмента (ещё древнее)
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(30));
        for seg_idx in 0..3 {
            let seg_start = oldest_latest - (6 - seg_idx) as i64 * 86400;
            for mi in 0..2 {
                let ts = seg_start + mi as i64 * 3600;
                let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
                let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
                msg.bodies.insert(
                    xmpp_parsers::message::Lang::default(),
                    format!("Expand2 seg{seg_idx} msg{mi}"),
                );
                app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(ts)));
            }
            app.handle_xmpp_event(XmppEvent::MamFinished {
                complete: true,
                target: target.clone(),
                rsm_after: None,
                rsm_first: None,
                stable: true,
            });
        }

        // Финальная проверка
        let buf = &app.buffers.buffers[buf_idx];
        eprintln!("\nПосле double scroll: {} сообщений", buf.messages.len());
        for (i, m) in buf.messages.iter().enumerate() {
            eprintln!("  [{i}] stamp={:?} {m}", buf.stamps.get(i));
        }

        let data_msgs: Vec<&str> = buf
            .messages
            .iter()
            .map(|s| s.as_str())
            .filter(|s| !s.starts_with('✓') && !s.starts_with('→'))
            .collect();
        let last_data = data_msgs.last().unwrap();
        assert!(
            last_data.contains("Latest msg 4"),
            "после double scroll последнее данное = Latest msg 4, а оно: {last_data}"
        );

        let real_stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..real_stamps.len() {
            assert!(
                real_stamps[i - 1] <= real_stamps[i],
                "stamps должны по возрастанию: {} > {} at index {}",
                real_stamps[i - 1],
                real_stamps[i],
                i
            );
        }
    }


    #[test]
    fn test_activate_buffer_with_prior_mam_messages() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-test-prior-mam-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 3 сообщения
        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@test",
                "them@test",
                "sql msg 0",
                history::Direction::Incoming,
                1000,
                &[MessageId::new("id-sql-0", IdKind::Origin)],
            )
            .ok();
            h.insert_with_ids(
                "me@test",
                "them@test",
                "sql msg 1",
                history::Direction::Incoming,
                2000,
                &[MessageId::new("id-sql-1", IdKind::Origin)],
            )
            .ok();
            h.insert_with_ids(
                "me@test",
                "them@test",
                "sql msg 2",
                history::Direction::Incoming,
                3000,
                &[MessageId::new("id-sql-2", IdKind::Origin)],
            )
            .ok();
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        // Шаг 1: MAM-сообщения приходят ДО activate_buffer (stale session)
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        let from: Jid = "them@test/res".parse().unwrap();
        let mam_msgs = vec![
            (1500, "mam msg 0"), // между sql msg 0 и sql msg 1
            (2500, "mam msg 1"), // между sql msg 1 и sql msg 2
            (3500, "mam msg 2"), // после sql msg 2
        ];
        for (ts, body) in &mam_msgs {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), body.to_string());
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(*ts)));
        }

        // Шаг 2: activate_buffer — грузит SQLite (с дедупом)
        app.activate_buffer(buf_idx);

        let buf = &app.buffers.buffers[buf_idx];
        eprintln!("\nПосле stale MAM + activate_buffer:");
        for (i, m) in buf.messages.iter().enumerate() {
            eprintln!("  [{i}] stamp={:?} {m}", buf.stamps.get(i));
        }

        // Проверки:
        // 1. Ни одно сообщение не потеряно (3 SQL + 3 MAM = 6)
        assert_eq!(
            buf.messages.len(),
            6,
            "должно быть 6 сообщений (3 SQL + 3 MAM)"
        );

        // 2. Сообщения в хронологическом порядке
        let stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "stamps по возрастанию: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }

        // 3. Последнее сообщение — самое новое
        assert!(
            buf.messages.last().unwrap().contains("mam msg 2"),
            "последнее = mam msg 2: {:?}",
            buf.messages.last()
        );

        // 4. Самое старое — sql msg 0 (oldest stamp)
        assert!(
            buf.messages.first().unwrap().contains("sql msg 0"),
            "первое = sql msg 0: {:?}",
            buf.messages.first()
        );
        assert_eq!(
            buf.oldest_stamp,
            Some(1000),
            "oldest_stamp должен быть 1000"
        );

        // Шаг 3: имитация скролла — try_auto_load_more
        // При scroll=msg_len-1 (наверху) триггерит MAM Expand
        let msg_count = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(msg_count - 1);
        app.try_auto_load_more(Some(30));

        // После try_auto_load_more буфер не должен схлопнуться
        let buf = &app.buffers.buffers[buf_idx];
        assert!(
            buf.messages.len() >= 6,
            "после скролла буфер не должен уменьшиться: {}",
            buf.messages.len()
        );
    }


    #[test]
    fn test_scroll_load_full_cycle_integrity() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-scroll-cycle-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 20 сообщений (1000-1019)
        {
            let h = history.lock().unwrap();
            for i in 0..20 {
                let ts = 1000 + i as i64;
                let body = format!("sql msg {i}");
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &body,
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{i}"), IdKind::Origin)],
                )
                .ok();
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let from: Jid = "them@test/res".parse().unwrap();

        // Шаг 1: activate_buffer — грузит SQLite (1000-1019)
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        let dump = |step: &str, app: &App| {
            let b = &app.buffers.buffers[buf_idx];
            eprintln!("\n=== {step} ===");
            for (i, m) in b.messages.iter().enumerate() {
                eprintln!("  [{i}] stamp={:?} {m}", b.stamps.get(i));
            }
            eprintln!("oldest_stamp={:?}", b.oldest_stamp);
        };

        dump("after activate_buffer (SQLite loaded)", &app);

        // Проверка: 20 SQLite-сообщений
        {
            let b = &app.buffers.buffers[buf_idx];
            assert_eq!(b.messages.len(), 20, "только SQLite после activate");
            // Все сообщения в порядке возрастания timestamp
            let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
            for i in 1..stamps.len() {
                assert!(
                    stamps[i - 1] <= stamps[i],
                    "chrono: {} > {} at idx {}",
                    stamps[i - 1],
                    stamps[i],
                    i
                );
            }
            assert_eq!(b.oldest_stamp, Some(1000), "oldest_stamp = 1000");
            assert_eq!(*stamps.last().unwrap(), 1019, "last sql msg stamp = 1019");
        }

        // Шаг 2: MAM Latest приносит 5 свежих сообщений (1020-1024)
        let mam_latest_stamps = [1020i64, 1021, 1022, 1023, 1024];
        for ts in &mam_latest_stamps {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            let body = format!("mam latest {}", ts - 1020);
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), body);
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(*ts)));
        }

        dump("after MAM Latest arrived", &app);

        // Проверка: буфер вырос на 5, хронология, last=1024, oldest=1000
        {
            let b = &app.buffers.buffers[buf_idx];
            assert_eq!(b.messages.len(), 25, "20 SQL + 5 MAM Latest");
            let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
            for i in 1..stamps.len() {
                assert!(
                    stamps[i - 1] <= stamps[i],
                    "chrono after MAM Latest: {} > {} at idx {}",
                    stamps[i - 1],
                    stamps[i],
                    i
                );
            }
            assert_eq!(*stamps.last().unwrap(), 1024, "last stamp = 1024");
            assert_eq!(b.oldest_stamp, Some(1000), "oldest_stamp still 1000");
            // Последнее сообщение — mam latest 4
            assert!(
                b.messages.last().unwrap().contains("mam latest 4"),
                "last msg = mam latest 4: {:?}",
                b.messages.last()
            );
        }

        // Шаг 3: скролл наверх
        let msg_count = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(msg_count - 1);
        app.try_auto_load_more(Some(30));

        dump("after try_auto_load_more (scroll up)", &app);

        // Шаг 4: MAM Expand — приносят сообщения до SQLite (900-999)
        // Всего 100 сообщений: 900-999
        let mam_expand_stamps: Vec<i64> = (900..1000).collect();
        for ts in &mam_expand_stamps {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            let body = format!("mam expand {}", ts - 900);
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), body);
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(*ts)));
        }

        dump("after MAM Expand arrived", &app);

        // Финальная проверка
        {
            let b = &app.buffers.buffers[buf_idx];
            let total = b.messages.len();

            // Должно быть 125 сообщений: 100 MAM Expand + 20 SQL + 5 MAM Latest
            assert_eq!(
                total, 125,
                "100 expand + 20 sql + 5 latest = 125, got {total}"
            );

            // Хронологический порядок
            let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
            // Может быть меньше stamps чем messages из-за None (live/status)
            let total_with_stamps = stamps.len();
            assert!(
                total_with_stamps >= 100,
                "as many stamps as possible: {total_with_stamps}"
            );

            for i in 1..stamps.len() {
                assert!(
                    stamps[i - 1] <= stamps[i],
                    "FINAL chrono break: {} > {} at idx {} (stamp #{})",
                    stamps[i - 1],
                    stamps[i],
                    i,
                    i
                );
            }

            // Последний stamp = 1024 (MAM Latest newest)
            assert_eq!(
                *stamps.last().unwrap(),
                1024,
                "last stamp must be 1024 (newest MAM Latest), got {}",
                stamps.last().unwrap()
            );

            // Последнее сообщение = "mam latest 4"
            if let Some(last_msg) = b.messages.last() {
                assert!(
                    last_msg.contains("mam latest 4"),
                    "last msg must be mam latest 4, got: {last_msg:?}"
                );
            }

            // oldest_stamp = 900
            assert_eq!(
                b.oldest_stamp,
                Some(900),
                "oldest_stamp must be 900, got {:?}",
                b.oldest_stamp
            );
        }

        // Шаг 5: второй скролл — load более старых из SQLite
        // (MAM Expand уже исчерпала архив)
        let msg_count2 = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(msg_count2 - 1);
        app.try_auto_load_more(Some(30));

        dump("after second scroll (try_auto_load_more)", &app);

        // Буфер не должен уменьшиться
        assert!(
            app.buffers.buffers[buf_idx].messages.len() >= 125,
            "buffer must not shrink: {}",
            app.buffers.buffers[buf_idx].messages.len()
        );
    }


    #[test]
    fn test_scroll_load_no_duplicates_on_overlap() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-no-dup-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 5 сообщений (1000-1004)
        {
            let h = history.lock().unwrap();
            for i in 0..5 {
                let ts = 1000 + i as i64;
                let body = format!("dup test msg {i}");
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &body,
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("dup-{i}"), IdKind::Origin)],
                )
                .ok();
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let from: Jid = "them@test/phone".parse().unwrap();

        // Шаг 1: activate_buffer — грузит SQLite
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        eprintln!("\n--- after activate (SQLite) ---");
        for (i, m) in app.buffers.buffers[buf_idx].messages.iter().enumerate() {
            eprintln!("  [{i}] {}", m);
        }

        // Шаг 2: MAM Latest с перекрытием + новые
        // timestamps 995-1004: 995-999 новые, 1000-1004 дубли SQLite
        let mam_stamps: Vec<i64> = (995..=1004).collect();
        for ts in &mam_stamps {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            let idx = ts - 995;
            let body = format!("dup test msg {idx}");
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), body);
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(*ts)));
        }

        eprintln!("\n--- after MAM Latest (overlap) ---");
        for (i, m) in app.buffers.buffers[buf_idx].messages.iter().enumerate() {
            eprintln!(
                "  [{i}] stamp={:?} {}",
                app.buffers.buffers[buf_idx].stamps.get(i),
                m
            );
        }

        // Проверка: MAM dedup при вставке фильтрует дубликаты по (bare_jid, body).
        // Сообщения 0-4 с тем же телом, что и в SQLite, должны быть пропущены.
        let msgs = &app.buffers.buffers[buf_idx].messages;
        for i in 0..5 {
            let body_sql = format!("dup test msg {i}");
            let count_sql = msgs.iter().filter(|m| m.contains(&body_sql)).count();
            eprintln!("  body '{body_sql}': count = {count_sql}");
            // Ровно одно вхождение — SQLite-версия; MAM-дубль отфильтрован
            assert_eq!(
                count_sql, 1,
                "body '{}' must NOT duplicate after MAM fix",
                body_sql
            );
        }

        // Проверка хронологии (допускаем равные stamp — дубли same timestamp)

        // Проверка хронологии (допускаем равные stamp — дубли same timestamp)
        let stamps: Vec<_> = app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter_map(|s| *s)
            .collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        assert_eq!(
            *stamps.last().unwrap(),
            1004,
            "last stamp = 1004, got {}",
            stamps.last().unwrap()
        );

        // Шаг 3: скролл → try_auto_load_more
        let msg_count = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(msg_count - 1);
        app.try_auto_load_more(Some(30));

        eprintln!("\n--- after try_auto_load_more ---");
        for (i, m) in app.buffers.buffers[buf_idx].messages.iter().enumerate() {
            eprintln!(
                "  [{i}] stamp={:?} {}",
                app.buffers.buffers[buf_idx].stamps.get(i),
                m
            );
        }

        // Буфер не должен уменьшиться
        assert!(
            app.buffers.buffers[buf_idx].messages.len() >= 10,
            "buffer must not shrink: {}",
            app.buffers.buffers[buf_idx].messages.len()
        );

        // Хронология после скролла
        let stamps2: Vec<_> = app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter_map(|s| *s)
            .collect();
        for i in 1..stamps2.len() {
            assert!(
                stamps2[i - 1] <= stamps2[i],
                "chrono after scroll: {} > {} at idx {}",
                stamps2[i - 1],
                stamps2[i],
                i
            );
        }
        assert_eq!(
            *stamps2.last().unwrap(),
            1004,
            "last stamp after scroll = 1004, got {}",
            stamps2.last().unwrap()
        );
    }


    #[test]
    fn test_status_messages_dont_break_stamped_order() {
        use crate::history::{self, History, IdKind, MessageId};
        use crate::mam::MamUserCmd;

        let dir = TempDir::with_prefix("xmpp-tui-status-order-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 5 сообщений (1000-1004)
        {
            let h = history.lock().unwrap();
            for i in 0..5 {
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &format!("hist {i}"),
                    history::Direction::Incoming,
                    1000 + i as i64,
                    &[MessageId::new(&format!("h-{i}"), IdKind::Origin)],
                )
                .ok();
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100); // не триггерить ExpandNext

        // Шаг 1: activate_buffer → SQLite 1000-1004
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        // Шаг 2: MAM Latest 1020-1024 (5 свежих)
        let from: Jid = "them@test/dev".parse().unwrap();
        for ts in [1020i64, 1021, 1022, 1023, 1024] {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("latest {}", ts - 1020),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Шаг 3: скролл → SQLite догрузка уже есть, добавим MAM Expand
        let msg_count = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(msg_count - 1);

        // Создаём Expand-сессию вручную, чтобы потом получить MamFinished → статус
        let target: Jid = "them@test".parse().unwrap();
        let expand_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: target.clone(),
            newest: 900,
            oldest: 999,
            groupchat: false,
        });
        if !expand_result.commands.is_empty() {
            // симулируем, что пришли результаты Expand (900-999)
            for ts in 900i64..1000 {
                let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
                msg.bodies.insert(
                    xmpp_parsers::message::Lang::default(),
                    format!("expand {}", ts - 900),
                );
                app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
            }
        }

        // Шаг 4: MamFinished — завершение Expand → статусное сообщение
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(target.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });

        // Дамп
        let b = &app.buffers.buffers[buf_idx];
        eprintln!("\n--- after MamFinished ---");
        for (i, m) in b.messages.iter().enumerate() {
            eprintln!("  [{i}] stamp={:?} {m}", b.stamps.get(i));
        }

        // Проверки
        let all_stamps: Vec<Option<i64>> = b.stamps.clone();
        let stamped_count = all_stamps.iter().filter(|s| s.is_some()).count();

        // Должно быть ~110 stamped сообщений (100 expand + 5 sql + 5 latest)
        assert!(
            stamped_count >= 100,
            "expected >=100 stamped msgs, got {stamped_count}"
        );

        // Последний Some(stamp) = 1024
        let last_some = all_stamps.iter().rev().find(|s| s.is_some());
        assert_eq!(
            last_some,
            Some(&Some(1024)),
            "last stamp must be 1024, got {:?}",
            last_some
        );

        // Последнее stamped сообщение — latest 4
        let last_stamped_idx = all_stamps.iter().rposition(|s| s.is_some()).unwrap();
        assert!(
            b.messages[last_stamped_idx].contains("latest 4"),
            "last stamped msg must be 'latest 4', got: {}",
            b.messages[last_stamped_idx]
        );

        // Есть статусное (содержит '→' или '✓')
        let has_status = b
            .messages
            .iter()
            .any(|m| m.contains('→') || m.contains('✓'));
        assert!(has_status, "expected status message (→ or ✓) in buffer");

        // Статусные сообщения после последнего stamped
        for i in (last_stamped_idx + 1)..b.messages.len() {
            assert!(
                b.stamps[i].is_none(),
                "msg after last stamped must have None stamp, idx {i} has {:?}",
                b.stamps[i]
            );
        }

        // Хронология stamped
        let stamps_only: Vec<i64> = all_stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps_only.len() {
            assert!(
                stamps_only[i - 1] <= stamps_only[i],
                "chrono: {} > {} at idx {}",
                stamps_only[i - 1],
                stamps_only[i],
                i
            );
        }

        // oldest_stamp = 900
        assert_eq!(
            b.oldest_stamp,
            Some(900),
            "oldest_stamp=900, got {:?}",
            b.oldest_stamp
        );
    }


    #[test]
    fn test_mam_latest_expand_live_interleaving() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-interleave-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 10 сообщений (0-9)
        {
            let h = history.lock().unwrap();
            for i in 0..10 {
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &format!("sql {i}"),
                    history::Direction::Incoming,
                    i as i64,
                    &[MessageId::new(&format!("s-{i}"), IdKind::Origin)],
                )
                .ok();
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(500);

        let from: Jid = "them@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        // После activate: SQLite 0-9 (10 msg)

        // Симулируем перемежающиеся события:
        // 1. MAM Latest 20-24 (5 свежих)
        // 2. Live "ping" (stamp=None)
        // 3. MAM Latest 15-19 (ещё 5, между SQLite и первым Latest)
        // 4. Live "pong"
        // 5. MAM Expand -10..-1 (10 старых)
        // 6. Live "end"

        // Шаг 1: Latest 20-24
        for ts in 20i64..=24 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), format!("l1 {}", ts));
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Шаг 2: Live "ping"
        let mut ping = xmpp_parsers::message::Message::new(Some(from.clone()));
        ping.bodies
            .insert(xmpp_parsers::message::Lang::default(), "ping".into());
        app.handle_xmpp_event(XmppEvent::Message(ping, from.clone(), None));

        // Шаг 3: Latest 15-19
        for ts in 15i64..=19 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), format!("l2 {}", ts));
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Шаг 4: Live "pong"
        let mut pong = xmpp_parsers::message::Message::new(Some(from.clone()));
        pong.bodies
            .insert(xmpp_parsers::message::Lang::default(), "pong".into());
        app.handle_xmpp_event(XmppEvent::Message(pong, from.clone(), None));

        // Шаг 5: Expand -10..-1
        for ts in -10i64..0 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("exp {}", ts),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Шаг 6: Live "end"
        let mut end = xmpp_parsers::message::Message::new(Some(from.clone()));
        end.bodies
            .insert(xmpp_parsers::message::Lang::default(), "end".into());
        app.handle_xmpp_event(XmppEvent::Message(end, from.clone(), None));

        // Дамп
        let b = &app.buffers.buffers[buf_idx];
        eprintln!("\n=== Interleaving result ===");
        for (i, m) in b.messages.iter().enumerate() {
            eprintln!("  [{i}] stamp={:?} {m}", b.stamps.get(i));
        }

        // Проверки
        // 1. Хронология
        let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..ss.len() {
            assert!(
                ss[i - 1] <= ss[i],
                "interleave chrono: {} > {} at idx {}",
                ss[i - 1],
                ss[i],
                i
            );
        }

        // 2. Live сообщения (stamp=None) — после всех stamped
        let last_stamped = b.stamps.iter().rposition(|s| s.is_some());
        if let Some(idx) = last_stamped {
            assert!(
                idx < b.messages.len() - 1,
                "there must be live msgs after stamped, stamped ends at {idx} of {}",
                b.messages.len()
            );
            // "ping", "pong", "end" — все с stamp=None
        }

        // 3. oldstamp = -10
        assert_eq!(
            b.oldest_stamp,
            Some(-10),
            "oldest_stamp = -10, got {:?}",
            b.oldest_stamp
        );

        // 4. Последнее stamped = 24 (latest 1 newest)
        let last_stamp = b.stamps.iter().filter_map(|s| *s).next_back();
        assert_eq!(
            last_stamp,
            Some(24),
            "last stamp must be 24, got {:?}",
            last_stamp
        );

        // 5. Live сообщения в конце: "ping", "pong", "end"
        // Порядок live = порядок вставки
        let live_msgs: Vec<&str> = b
            .messages
            .iter()
            .filter(|m| !m.contains('[')) // без timestamp → служебные/live
            .map(|m| m.as_str())
            .collect();
        eprintln!("live-only msgs: {:?}", live_msgs);
    }


    #[test]
    fn test_massive_mam_batch_preserves_order() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(500);

        let from: Jid = "them@test/mass".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        // 500 MAM-сообщений с timestamps 0-499
        for ts in 0i64..500 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), format!("bulk {ts}"));
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Добавляем live сообщение в конце
        let mut live = xmpp_parsers::message::Message::new(Some(from.clone()));
        live.bodies
            .insert(xmpp_parsers::message::Lang::default(), "final live".into());
        app.handle_xmpp_event(XmppEvent::Message(live, from, None));

        let b = &app.buffers.buffers[buf_idx];
        eprintln!("\n=== Massive MAM batch ===");
        eprintln!(
            "total: {}, stamped: {}",
            b.messages.len(),
            b.stamps.iter().filter(|s| s.is_some()).count()
        );

        // Хронология
        let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..ss.len() {
            assert!(
                ss[i - 1] <= ss[i],
                "BULK chrono break: {} > {} at idx {}",
                ss[i - 1],
                ss[i],
                i
            );
        }

        // Последний stamp = 499
        assert_eq!(
            *ss.last().unwrap(),
            499,
            "last stamp = 499, got {}",
            ss.last().unwrap()
        );

        // oldest_stamp = 0 (от первого MAM сообщения)
        assert_eq!(
            b.oldest_stamp,
            Some(0),
            "oldest_stamp after bulk = 0, got {:?}",
            b.oldest_stamp
        );

        // live сообщение в конце
        let last_msg = b.messages.last().unwrap();
        assert!(
            last_msg.contains("final live"),
            "last msg must be 'final live', got: {last_msg}"
        );
    }


    #[test]
    fn test_scroll_with_mam_overlap_offset() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-offset-race-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 100 сообщений (0-99)
        {
            let h = history.lock().unwrap();
            for i in 0..100 {
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &format!("sql {i}"),
                    history::Direction::Incoming,
                    i as i64,
                    &[MessageId::new(&format!("s-{i}"), IdKind::Origin)],
                )
                .ok();
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(500);

        let from: Jid = "them@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        // activate_buffer грузит 50 SQLite (0-49, не 0-99)
        // (limit=50 в load_history_for_buffer)
        {
            let b = &app.buffers.buffers[buf_idx];
            eprintln!("after activate: {} msgs", b.messages.len());
            assert_eq!(
                b.messages.len(),
                50,
                "activate loads 50 SQL msgs, got {}",
                b.messages.len()
            );
        }

        // MAM Latest: 50 сообщений (50-99) — дубли SQLite 50-99
        // Плюс 5 свежих (100-104), которых нет в SQLite
        for ts in 50i64..=104 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            let idx = ts - 50;
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("mam latest {idx}"),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        {
            let b = &app.buffers.buffers[buf_idx];
            eprintln!("after MAM Latest: {} msgs", b.messages.len());
            let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
            eprintln!(
                "  stamps: {}..{}, oldest={:?}",
                ss.first().copied().unwrap_or(0),
                ss.last().copied().unwrap_or(0),
                b.oldest_stamp
            );
            // buffer: SQLite 0-49 (50) + MAM 50-104 (55) = 105
            assert_eq!(
                b.messages.len(),
                105,
                "50 SQL + 55 MAM = 105, got {}",
                b.messages.len()
            );
        }

        // Scroll: SQLite offset=105 (empty), MAM Expand -50..-1
        let pre_len = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.buffers[buf_idx].set_scroll(pre_len.saturating_sub(1));
        app.try_auto_load_more(Some(30));

        for ts in -50i64..0 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("mam expand {}", ts + 50),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        {
            let b = &app.buffers.buffers[buf_idx];
            eprintln!("after scroll+expand: {} msgs", b.messages.len());
            let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
            for i in 1..ss.len() {
                assert!(
                    ss[i - 1] <= ss[i],
                    "final chrono: {} > {} at idx {}",
                    ss[i - 1],
                    ss[i],
                    i
                );
            }
            assert_eq!(
                *ss.last().unwrap(),
                104,
                "last stamp = 104, got {}",
                ss.last().unwrap()
            );
            assert_eq!(
                b.oldest_stamp,
                Some(-50),
                "oldest_stamp = -50, got {:?}",
                b.oldest_stamp
            );
        }
    }


    #[test]
    fn test_mam_message_without_body_no_crash() {
        // MAM-сообщение без bodies — не должно паниковать
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let from: Jid = "bob@test/laptop".parse().unwrap();
        let msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        // msg.bodies пуст по умолчанию
        app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(1000)));
        // Сообщение без body не добавляется в буфер (нет текста для отображения)
        let buf_idx = app.buffers.find_by_jid("bob@test");
        assert!(buf_idx.is_none() || app.buffers.buffers[buf_idx.unwrap()].messages.is_empty());
    }


    #[test]
    fn test_mam_identical_timestamps() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let buf_idx = app.buffers.get_or_create_chat("alice@test");
        let from: Jid = "alice@test/home".parse().unwrap();

        // 5 сообщений с одинаковым timestamp 1000
        for i in 0..5 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("same ts msg {i}"),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(1000)));
        }

        // Все 5 — с stamp=1000, хронология сохраняется
        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(b.messages.len(), 5);
        for s in &b.stamps {
            assert_eq!(*s, Some(1000));
        }
        // Порядок: msg 0, 1, 2, 3, 4
        for i in 0..5 {
            assert!(
                b.messages[i].contains(&format!("same ts msg {i}")),
                "order: msg {i} at idx {i}: {:?}",
                b.messages[i]
            );
        }
    }


    #[test]
    fn test_massive_mam_batch_1000() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let buf_idx = app.buffers.get_or_create_chat("mass@test");
        let from: Jid = "mass@test/bulk".parse().unwrap();

        // 1000 MAM-сообщений с timestamps 0..999
        for i in 0..1000 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("massive msg {i}"),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(i)));
        }

        let b = &app.buffers.buffers[buf_idx];
        // max_lines=2000, messages влезают без overflow
        assert_eq!(b.messages.len(), 1000);

        // Хронология не нарушена
        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono breach: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        assert_eq!(stamps[0], 0);
        assert_eq!(*stamps.last().unwrap(), 999);

        // Каждое сообщение на своём месте
        for i in 0..1000 {
            assert!(
                b.messages[i].contains(&format!("massive msg {i}")),
                "msg {i} at idx {i}: {:?}",
                b.messages[i]
            );
        }
    }


    #[test]
    fn test_mam_latest_expand_overlapping_same_jid() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100); // не триггерить ExpandNext

        let buf_idx = app.buffers.get_or_create_chat("overlap@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "overlap@test/dev".parse().unwrap();

        // Пакет A: сообщения 500-504 (как MAM Latest)
        for ts in 500i64..=504 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("batchA {}", ts - 500),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Пакет B: сообщения 100-199 (как MAM Expand — другой диапазон, без перекрытия)
        for ts in 100i64..200 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("batchB {}", ts - 100),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        let b = &app.buffers.buffers[buf_idx];
        // Должны быть все: 100..199 + 500..504 = 105 сообщений
        assert_eq!(
            b.messages.len(),
            105,
            "all messages from both batches: {}",
            b.messages.len()
        );

        // Хронология
        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono with overlapping sessions: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        assert_eq!(stamps[0], 100);
        assert_eq!(*stamps.last().unwrap(), 504);
    }


    #[test]
    fn test_mam_live_interleaving_same_timestamp() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let buf_idx = app.buffers.get_or_create_chat("interleave@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "interleave@test/phone".parse().unwrap();

        // 1. Живое сообщение (без timestamp)
        let mut live = xmpp_parsers::message::Message::new(Some(from.clone()));
        live.bodies
            .insert(xmpp_parsers::message::Lang::default(), "live first".into());
        app.handle_xmpp_event(XmppEvent::Message(live, from.clone(), None));

        // 2. MAM с timestamp 100
        let mut mam1 = xmpp_parsers::message::Message::new(Some(from.clone()));
        mam1.bodies
            .insert(xmpp_parsers::message::Lang::default(), "mam ts 100".into());
        app.handle_xmpp_event(XmppEvent::Message(mam1, from.clone(), Some(100)));

        // 3. Ещё одно живое
        let mut live2 = xmpp_parsers::message::Message::new(Some(from.clone()));
        live2
            .bodies
            .insert(xmpp_parsers::message::Lang::default(), "live second".into());
        app.handle_xmpp_event(XmppEvent::Message(live2, from.clone(), None));

        // 4. MAM с тем же timestamp 100
        let mut mam2 = xmpp_parsers::message::Message::new(Some(from.clone()));
        mam2.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "mam ts 100 dup".into(),
        );
        app.handle_xmpp_event(XmppEvent::Message(mam2, from.clone(), Some(100)));

        // Порядок в буфере (от старых к новым):
        // [mam ts 100 (stamp=100), mam ts 100 dup (stamp=100),
        //  live first (None), live second (None)]
        // Живые (None) — после всех штампованных.
        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(b.messages.len(), 4);
        assert!(b.messages[0].contains("mam ts 100"), "0: MAM first");
        assert!(b.messages[1].contains("mam ts 100 dup"), "1: MAM second");
        assert!(b.messages[2].contains("live first"), "2: live first");
        assert!(b.messages[3].contains("live second"), "3: live second");
    }


    #[test]
    fn test_mam_finished_between_batches() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100);
        let buf_idx = app.buffers.get_or_create_chat("batch@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "batch@test/dev".parse().unwrap();
        let target: Jid = "batch@test".parse().unwrap();

        // Пачка 1: MAM с timestamps 100-104
        for ts in 100i64..=104 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("batch1 {}", ts - 100),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // MamFinished для сессии (даже без Expand — просто проверяем, что
        // статусное сообщение не ломает хронологию)
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(target.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });

        // Пачка 2: MAM с timestamps 50-99 (старше первой пачки)
        for ts in 50i64..100 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies.insert(
                xmpp_parsers::message::Lang::default(),
                format!("batch2 {}", ts - 50),
            );
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts)));
        }

        // Ещё один MamFinished
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(target.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });

        let b = &app.buffers.buffers[buf_idx];
        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();

        // Хронология не нарушена статусными сообщениями (None stamps)
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono after MamFinished between batches: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        // Все MAM-сообщения присутствуют: 50..104 = 55 сообщений
        assert_eq!(stamps.len(), 55, "total stamped messages: {}", stamps.len());
        assert_eq!(stamps[0], 50);
        assert_eq!(*stamps.last().unwrap(), 104);
    }


    #[test]
    fn test_buffer_overflow_with_continuous_mam() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        // Установим лимит строк в 100
        app.buffers.set_max_lines(100);

        let buf_idx = app.buffers.get_or_create_chat("overflow@test");
        let from: Jid = "overflow@test/bulk".parse().unwrap();

        // 500 MAM-сообщений — буфер должен держаться в рамках max_lines
        for i in 0..500 {
            let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
            msg.bodies
                .insert(xmpp_parsers::message::Lang::default(), format!("flood {i}"));
            app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(i)));
        }

        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(
            b.messages.len(),
            100,
            "buffer must be capped at max_lines=100, got {}",
            b.messages.len()
        );

        // Выжили самые новые (400-499)
        assert!(
            b.messages.iter().any(|m| m.contains("flood 499")),
            "newest flood 499 must survive"
        );
        assert!(
            !b.messages.iter().any(|m| m.contains("flood 0")),
            "oldest flood 0 must be drained"
        );

        // Хронология не нарушена
        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono after overflow: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
    }


    #[test]
    fn test_mam_scroll_up_does_not_lose_messages() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100); // не лезем в ExpandNext

        let from: Jid = "friend@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("friend@test");
        app.buffers.activate(buf_idx);

        // Шаг 1: MAM Latest — 3 свежих сообщения (stamps 100, 101, 102)
        for ts in 100i64..=102 {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("fresh {ts}"), ts));
        }

        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(b.messages.len(), 3, "3 свежих после Latest");
        assert_eq!(b.oldest_stamp, Some(100));

        // Шаг 2: MAM Expand — 4 старых сообщения (stamps 10, 11, 12, 13),
        // которые сервер может отдать в любом порядке (RSM backward = newest-first)
        // Симулируем оба варианта
        for ts in [13i64, 12, 11, 10] {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("old {ts}"), ts));
        }

        let b = &app.buffers.buffers[buf_idx];
        // Должны быть ВСЕ: 10, 11, 12, 13, 100, 101, 102 = 7
        assert_eq!(
            b.messages.len(),
            7,
            "total msg count after Expand: {} (expected 7)",
            b.messages.len()
        );

        // Каждое сообщение физически присутствует
        let expected_bodies: Vec<String> = [
            (10, "old"),
            (11, "old"),
            (12, "old"),
            (13, "old"),
            (100, "fresh"),
            (101, "fresh"),
            (102, "fresh"),
        ]
        .iter()
        .map(|(ts, prefix)| format!("{prefix} {ts}"))
        .collect();
        for body in &expected_bodies {
            let found = b.messages.iter().any(|m| m.contains(body.as_str()));
            assert!(found, "message '{body}' must exist in buffer");
        }

        // Хронологический порядок (stamps не убывают)
        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono broken: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }

        // oldest_stamp обновлён
        assert_eq!(b.oldest_stamp, Some(10));

        // scroll=0 (конец) — видим самые свежие
        app.buffers.buffers[buf_idx].set_scroll(0);
        let b2 = &app.buffers.buffers[buf_idx];
        let (start, end) = b2.visible_window(10);
        let recent_bodies: Vec<&str> = b2.messages[start..end]
            .iter()
            .map(|m| m.split("> ").nth(1).unwrap_or(m))
            .collect();
        // Последние visible_window строк должны включать свежие сообщения
        assert!(
            recent_bodies.iter().any(|s| s.contains("fresh 102")),
            "scroll=0 должен показывать свежие: {:?}",
            recent_bodies
        );
    }


    #[test]
    fn test_mam_scroll_up_survives_close_reopen() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100);

        let from: Jid = "friend@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("friend@test");
        app.buffers.activate(buf_idx);

        // Latest
        for ts in 100i64..=102 {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("fresh {ts}"), ts));
        }
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 3);

        // Expand
        for ts in [13i64, 12, 11, 10] {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("old {ts}"), ts));
        }
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 7);

        // Симуляция /close + reopen буфера
        app.buffers.remove(buf_idx);
        let buf_idx2 = app.buffers.get_or_create_chat("friend@test");
        app.buffers.activate(buf_idx2);

        // После reopen буфер пуст (close стёр) — MAM Latest должен
        // заново подгрузить последние сообщения
        for ts in 100i64..=102 {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("fresh {ts}"), ts));
        }

        let b = &app.buffers.buffers[buf_idx2];
        assert_eq!(
            b.messages.len(),
            3,
            "после reopen + Latest должно быть 3, got {}",
            b.messages.len()
        );

        let stamps: Vec<_> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(stamps[i - 1] <= stamps[i], "chrono broken after reopen");
        }
    }


    #[test]
    fn test_mam_scroll_up_with_scroll_integrity() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(100);

        let from: Jid = "jane@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("jane@test");
        app.buffers.activate(buf_idx);
        app.buffers.buffers[buf_idx].set_max_lines(1000);

        // Latest: 50 сообщений
        for ts in 100i64..150 {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("late {ts}"), ts));
        }
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 50);

        // Симулируем скролл: scroll=40 (показывает 40-е от конца)
        let height = 10usize;
        app.buffers.buffers[buf_idx].set_scroll(40);
        let (start, end) = app.buffers.buffers[buf_idx].visible_window(height);
        // Проверяем, что окно не вылезло за границы
        assert!(
            start < end,
            "visible window should be valid: {start}..{end}"
        );
        assert!(
            end <= app.buffers.buffers[buf_idx].messages.len(),
            "visible window end {} <= msg.len {}",
            end,
            app.buffers.buffers[buf_idx].messages.len()
        );

        // Expand: 30 сообщений ДО existing (stamps 70-99)
        for ts in (70i64..100).rev() {
            // newest-first, как RSM backward
            app.handle_xmpp_event(make_mam_msg(&from, &format!("old {ts}"), ts));
        }

        let b = &app.buffers.buffers[buf_idx];
        // Должно быть 80 сообщений
        assert_eq!(
            b.messages.len(),
            80,
            "total = 50 latest + 30 expand = 80, got {}",
            b.messages.len()
        );

        // scroll=40, окно height=10 — показывает что-то осмысленное
        let (start2, end2) = b.visible_window(height);
        let win_msgs: Vec<&str> = b.messages[start2..end2]
            .iter()
            .map(|m| m.split("> ").nth(1).unwrap_or(m))
            .collect();

        // После расширения окно должно показывать корректный диапазон
        assert!(!win_msgs.is_empty(), "window should have messages");
        assert!(end2 <= b.messages.len(), "end within bounds");

        // Возврат scroll=0 должен показать последние (самые свежие)
        app.buffers.buffers[buf_idx].set_scroll(0);
        let b2 = &app.buffers.buffers[buf_idx];
        let (s3, e3) = b2.visible_window(height);
        let tail: Vec<&str> = b2.messages[s3..e3]
            .iter()
            .map(|m| m.split("> ").nth(1).unwrap_or(m))
            .collect();
        assert!(
            tail.iter().any(|s| s.contains("late 149")),
            "scroll=0 must show the newest: {:?}",
            tail
        );
        assert!(
            tail.iter().any(|s| s.contains("late 140")),
            "scroll=0 must include original messages: {:?}",
            tail
        );
    }


    #[test]
    fn test_mam_engine_expand_full_cycle() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        // min_messages=0 чтобы ExpandNext не триггерился
        app.mam_engine.set_min_messages(0);

        let from: Jid = "alice@test/dev".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("alice@test");
        app.buffers.activate(buf_idx);
        app.buffers.buffers[buf_idx].set_max_lines(1000);

        // Шаг 1: MAM Latest — 5 сообщений
        for ts in 100i64..=104 {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("late {ts}"), ts));
        }
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 5);
        assert_eq!(app.buffers.buffers[buf_idx].oldest_stamp, Some(100));

        // Шаг 2: Expand через MamEngine
        let jid: Jid = "alice@test".parse().unwrap();
        let result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 50,
            oldest: 100,
            groupchat: false,
        });
        // Должна быть создана сессия и отправлена 1 команда
        assert!(app.mam_engine.has_session("alice@test"));
        assert_eq!(result.commands.len(), 1);
        let cmd = &result.commands[0];
        // Команда — RequestMam с start=50, end=100
        if let XmppCommand::RequestMam { to, start, end, .. } = cmd {
            assert_eq!(to.to_string(), "alice@test");
            assert_eq!(*start, Some(50));
            assert_eq!(*end, Some(100));
        } else {
            panic!("expected RequestMam");
        }

        // Шаг 3: симулируем ответ сервера — 3 сообщения + MamFinished incomplete
        for ts in [60i64, 70, 80] {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("exp {ts}"), ts));
        }
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            8,
            "буфер: 5 latest + 3 expand = 8"
        );

        // MamFinished с complete=false и RSM-after (есть ещё страницы)
        let fin_result =
            app.mam_engine
                .on_finished(&jid, false, Some("rsm-cursor-1".into()), None, 8);
        // Должно быть RSM-продолжение
        assert_eq!(
            fin_result.commands.len(),
            1,
            "on_finished incomplete должен вернуть RSM-продолжение"
        );
        if let Some(XmppCommand::RequestMam { rsm_after, .. }) = fin_result.commands.first() {
            assert_eq!(
                rsm_after.as_deref(),
                Some("rsm-cursor-1"),
                "RSM forward: rsm_after = cursor"
            );
        } else {
            panic!("expected RequestMam с rsm_after");
        }

        // Шаг 4: вторая страница Expand — 2 сообщения + MamFinished complete
        for ts in [55i64, 58] {
            app.handle_xmpp_event(make_mam_msg(&from, &format!("exp {ts}"), ts));
        }
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            10,
            "буфер: 5 latest + 5 expand = 10"
        );

        let fin_result2 = app.mam_engine.on_finished(&jid, true, None, None, 10);
        // Должно быть Complete + SessionDone (сегмент завершён, больше нет)
        assert!(
            fin_result2
                .events
                .iter()
                .any(|e| matches!(e, MamEvent::Complete { .. })),
            "должен быть Complete"
        );
        assert!(
            fin_result2
                .events
                .iter()
                .any(|e| matches!(e, MamEvent::SessionDone { .. })),
            "должен быть SessionDone"
        );
        // Сессия должна быть удалена, JID exhausted
        assert!(
            !app.mam_engine.has_session("alice@test"),
            "сессия удалена после Complete"
        );
        assert!(
            app.mam_engine.is_exhausted("alice@test"),
            "JID exhausted после полного Expand"
        );

        // Шаг 5: проверка буфера
        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(b.messages.len(), 10);
        // Хронологический порядок
        let stamps: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        // oldest_stamp = 55 (самое старое expand сообщение)
        assert_eq!(b.oldest_stamp, Some(55));

        // scroll=0 показывает последние (latest 104)
        app.buffers.buffers[buf_idx].set_scroll(0);
        let b = &app.buffers.buffers[buf_idx];
        let (s, e) = b.visible_window(5);
        assert!(s < e, "visible window не пустой");
        let tail: Vec<&str> = b.messages[s..e].iter().map(|m| m.as_str()).collect();
        assert!(
            tail.iter().any(|m| m.contains("late 104")),
            "scroll=0 должен показывать самые свежие: {:?}",
            tail
        );

        // Шаг 6: try_auto_load_more с exhausted JID (cmd_tx=None, поэтому
        // команды не уходят). Проверяем, что буфер не сломан.
        {
            let pre_len = app.buffers.buffers[buf_idx].messages.len();
            app.try_auto_load_more(Some(30));
            // После try_auto_load_more буфер не должен уменьшиться
            assert_eq!(
                app.buffers.buffers[buf_idx].messages.len(),
                pre_len,
                "try_auto_load_more не удаляет сообщения из буфера"
            );
            // И самое свежее сообщение всё ещё на месте
            let b = &app.buffers.buffers[buf_idx];
            assert!(
                b.messages.iter().any(|m| m.contains("late 104")),
                "latest message survives try_auto_load_more"
            );
        }
    }


    #[test]
    fn test_scroll_near_top_sends_older_page() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let jid: Jid = jid_key.parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, jid_key);

        insert_mam_batch(&mut app, &jid, 100, 5, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        // Симулируем scroll near top
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(5));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                XmppCommand::RequestMam {
                    start: None,
                    end: Some(100),
                    ..
                }
            )),
            "жест вверх на конце локальной истории просит одну страницу \
             старше oldest_stamp — сервер перепрыгнет свою дыру сам, окно \
             же на пустом месте встало бы намертво: {cmds:?}"
        );
        assert!(
            app.mam_engine.has_session(jid_key) && !app.mam_engine.is_expanding(jid_key),
            "активна Older-сессия, не Expand"
        );
    }


    #[test]
    fn test_scroll_near_top_sends_older_when_no_stamp() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let buf_idx = setup_buffer_no_mam(&mut app, jid_key);

        // Буфер пуст, oldest_stamp = None
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(5));

        let cmds = drain_commands(&mut cmd_rx);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                XmppCommand::RequestMam { end: Some(e), .. }
                    if (now - 3600..=now + 3600).contains(e)
            )),
            "без oldest_stamp якорь запроса — «сейчас»: страница «до 1970 \
             года» (end=0) гарантированно пуста на любом сервере: {cmds:?}"
        );
    }


    #[test]
    fn test_scroll_far_from_top_does_nothing() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let buf_idx = setup_mam_buffer(&mut app, jid_key);
        let jid: Jid = jid_key.parse().unwrap();

        insert_mam_batch(&mut app, &jid, 100, 20, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        // scroll=5 при msg_len=20, height=10: max_scroll=10, scroll+3=8 < 10 → не наверху
        app.buffers.buffers[buf_idx].scroll = 5;
        app.try_auto_load_more(Some(10));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.is_empty(),
            "scroll far from top → без команд: {cmds:?}"
        );
    }


    #[test]
    fn test_scroll_while_session_active_is_guarded() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let jid: Jid = jid_key.parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, jid_key);

        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        // Запускаем Expand вручную (создаём сессию)
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        assert!(app.mam_engine.has_session(jid_key));
        drain_commands(&mut cmd_rx);

        // Повторный scroll → guard срабатывает (has_session)
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(5));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.is_empty(),
            "scroll while session active → guard: {cmds:?}"
        );
    }


    #[test]
    fn test_expand_normal_updates_buffer() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        // Latest 3 сообщения
        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        // Expand: 3 старых сообщения
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        drain_commands(&mut cmd_rx);

        insert_mam_batch(&mut app, &jid, 10, 3, "exp");
        sim_mam_finished(&mut app, &jid, true, None);

        // 3 latest + 3 expand + 1 Complete (latest) + 1 Complete (expand) = 8 total
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 8);
        assert_eq!(
            data_count(&app, buf_idx),
            6,
            "6 data messages: 3 latest + 3 expand"
        );
        // Хронология: exp 10, 11, 12, late 100, 101, 102
        let stamps: Vec<i64> = app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter_map(|s| *s)
            .collect();
        assert_eq!(stamps, vec![10, 11, 12, 100, 101, 102]);
        assert_eq!(app.buffers.buffers[buf_idx].oldest_stamp, Some(10));
        assert!(
            app.mam_engine.is_exhausted("bob@test"),
            "Expand complete → exhausted"
        );
    }


    #[test]
    fn test_expand_multi_segment() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        app.mam_engine = crate::mam::MamEngine::new(crate::mam::MamConfig {
            gap_fill_step_days: 1,
            min_messages: 0,
            ..Default::default()
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        // Latest 1 сообщение (ts=2_000_000)
        insert_mam_batch(&mut app, &jid, 2_000_000, 1, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(2_000_000);
        drain_commands(&mut cmd_rx);

        // Expand с range ~3.5 дня → 4 сегмента (step=86400)
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 1_700_000,
            oldest: 2_000_000,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        drain_commands(&mut cmd_rx);

        // Сегмент 1
        insert_mam_batch(&mut app, &jid, 1_913_600, 2, "seg1");
        sim_mam_finished(&mut app, &jid, true, None);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "после сегмента 1 должен быть сегмент 2: {cmds:?}"
        );

        // Сегмент 2
        insert_mam_batch(&mut app, &jid, 1_827_200, 2, "seg2");
        sim_mam_finished(&mut app, &jid, true, None);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "после сегмента 2 должен быть сегмент 3: {cmds:?}"
        );

        // Сегмент 3
        insert_mam_batch(&mut app, &jid, 1_740_800, 2, "seg3");
        sim_mam_finished(&mut app, &jid, true, None);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "после сегмента 3 должен быть сегмент 4: {cmds:?}"
        );

        // Сегмент 4 (последний)
        insert_mam_batch(&mut app, &jid, 1_700_000, 2, "seg4");
        sim_mam_finished(&mut app, &jid, true, None);

        assert_eq!(
            data_count(&app, buf_idx),
            1 + 2 * 4,
            "1 latest + 4 segs×2 = 9 data messages"
        );
        assert!(
            app.mam_engine.is_exhausted("bob@test"),
            "после всех сегментов → exhausted"
        );
    }


    #[test]
    fn test_expand_paginated_within_segment() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        drain_commands(&mut cmd_rx);

        // Страница 1: incomplete + RSM
        insert_mam_batch(&mut app, &jid, 10, 2, "exp");
        sim_mam_finished(&mut app, &jid, false, Some("rsm-page2"));
        let cont = drain_commands(&mut cmd_rx);
        assert!(
            cont.iter().any(
                |c| matches!(c, XmppCommand::RequestMam { rsm_after: Some(a), .. }
                if a == "rsm-page2")
            ),
            "должен быть RSM continuation с rsm_after=rsm-page2: {cont:?}"
        );

        // Страница 2: complete
        insert_mam_batch(&mut app, &jid, 8, 2, "exp");
        sim_mam_finished(&mut app, &jid, true, None);

        // 3 latest + 4 expand (2 pages) + 1 Complete (latest) + 1 Complete (expand)
        assert_eq!(
            data_count(&app, buf_idx),
            7,
            "3 latest + 4 expand = 7 data messages"
        );
    }


    #[test]
    fn test_expand_empty_segment_exhausts() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        drain_commands(&mut cmd_rx);

        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        drain_commands(&mut cmd_rx);

        // Пустой ответ
        sim_mam_finished(&mut app, &jid, true, None);

        // 3 latest data + 1 Complete (latest) + 0 expand + 1 Complete (expand)
        assert_eq!(
            data_count(&app, buf_idx),
            3,
            "пустой сегмент не добавляет data-сообщений"
        );
        assert!(
            app.mam_engine.is_exhausted("bob@test"),
            "пустой Expand → exhausted"
        );
    }


    #[test]
    fn test_mam_dedup_same_body_same_sender() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = "alice@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "alice@test");

        // Отправляем одно и то же сообщение дважды
        for _ in 0..2 {
            app.handle_xmpp_event(make_mam_msg(&jid, "hello world", 100));
        }

        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            1,
            "дубликат тела не вставляется (dedup)"
        );
    }

    /// Воспроизводит баг: overflow drain в load_history_at_offset вычищает
    /// MAM-хвост. Когда количество вновь вставленных SQLite сообщений меньше
    /// overflow, drain(inserted..inserted+overflow) удаляет часть уже
    /// существовавших MAM-сообщений — хвост теряется.
    #[test]
    fn test_tail_cut_by_history_overflow_bug() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-tail-bug-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite пустая — наполним её ПОСЛЕ вставки MAM, чтобы
        // handle_xmpp_event не загрузил историю раньше времени
        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history.clone()),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let _jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("bob@test");

        // max_lines = 10 для буфера (обходим MIN_BUFFER_LINES=100)
        app.buffers.max_lines = 10;
        app.buffers.buffers[buf_idx].set_max_lines(10);

        // Вставляем 8 MAM (timestamp 200..207) напрямую в буфер,
        // минуя handle_xmpp_event — чтобы load_history_if_empty не сработал
        {
            let stamps: Vec<String> = (200i64..208)
                .map(|ts| app.format_stamp(ts))
                .collect();
            let buf = &mut app.buffers.buffers[buf_idx];
            for (i, ts) in (200i64..208).enumerate() {
                let line = format!("[{}] <bob@test> mam {ts}", stamps[i]);
                let pos = buf.find_insert_pos(ts);
                buf.insert_at(pos, line, Some(ts));
            }
        }
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            8,
            "8 MAM в буфере"
        );

        // Теперь наполняем SQLite 8 сообщениями (timestamp 100..107)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..108 {
                h.insert_with_ids(
                    "me@test",
                    "bob@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        // load_history_at_offset загружает 8 SQLite → в буфере 16 > max=10
        app.load_history_at_offset("bob@test", buf_idx, 8, 0);

        let buf = &app.buffers.buffers[buf_idx];
        assert!(
            buf.messages.len() <= 10,
            "буфер не превышает max_lines=10: {}",
            buf.messages.len()
        );

        // ---- BUG: MAM хвост обрезан ----
        // После overflow drain(inserted..) выживает меньше 8 MAM.
        let mam_survivors: Vec<&String> = buf
            .messages
            .iter()
            .filter(|m| m.contains("mam "))
            .collect();
        assert!(
            mam_survivors.len() == 8,
            "BUG: выжило {} MAM из 8: {:?}",
            mam_survivors.len(),
            buf.messages,
        );
    }

    /// Проверяет, что хронологический порядок не нарушен после загрузки
    /// истории: stamps в буфере должны быть неубывающими (старые → новые).
    /// Живые сообщения (stamp=None) считаются новее любых штампованных.
    #[test]
    fn test_history_order_preserved() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-order-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 15 сообщений (timestamp 100..114)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..115 {
                h.insert_with_ids(
                    "me@test",
                    "carol@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let jid: Jid = "carol@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("carol@test");

        // 5 MAM (timestamp 200..204) — свежее SQLite
        for ts in 200i64..205 {
            app.handle_xmpp_event(make_mam_msg(&jid, &format!("mam {ts}"), ts));
        }

        // Загружаем SQLite
        app.load_history_at_offset("carol@test", buf_idx, 15, 0);

        let buf = &app.buffers.buffers[buf_idx];
        let stamps: Vec<Option<i64>> = buf.stamps.iter().take(buf.messages.len()).copied().collect();

        // Все штампованные от SQLite должны идти до MAM (или быть ≤),
        // а MAM — до живых (None). Проверяем неубывание.
        let mut prev: Option<i64> = None;
        for (i, &s) in stamps.iter().enumerate() {
            match (prev, s) {
                (_, None) => {} // живое — всё, что угодно после него
                (None, Some(_)) => prev = s,
                (Some(p), Some(cur)) => {
                    assert!(
                        p <= cur,
                        "порядок нарушен на индексе {i}: {p} > {cur}, stamps={stamps:?}"
                    );
                    prev = s;
                }
            }
        }
    }

    // ===================================================================
    // Комплексные тесты: загрузка истории, догрузка, выгрузка, граничные случаи
    // ===================================================================

    /// load_history_since через activate_buffer с history_auto_load_minutes.
    /// Проверяет, что после активации в буфере есть сообщения из SQLite
    /// и MAM-хвост не обрезан.
    #[test]
    fn test_history_load_since_on_activate() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hls-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 12 сообщений (timestamp 100..111)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..112 {
                h.insert_with_ids(
                    "me@test",
                    "dave@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut ui = UiConfig::default();
        ui.tab_bar.enabled = false;
        // Активируем автоподгрузку на 1440 минут (сутки) — захватит все sql
        ui.history_auto_load_minutes = 1440;

        let mut app = App::new(
            "me@test".into(),
            None,
            ui,
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.mam_engine.set_min_messages(0);

        let jid: Jid = "dave@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("dave@test");

        // Добавляем MAM (timestamp 200..204)
        for ts in 200i64..205 {
            app.handle_xmpp_event(make_mam_msg(&jid, &format!("mam {ts}"), ts));
        }
        let pre_mam_count = app.buffers.buffers[buf_idx]
            .messages
            .iter()
            .filter(|m| m.contains("mam "))
            .count();

        // Активируем буфер — это вызовет load_history_since
        app.activate_buffer(buf_idx);

        let buf = &app.buffers.buffers[buf_idx];
        assert!(!buf.messages.is_empty(), "буфер не пуст после activate");
        assert!(buf.messages.len() <= buf.max_lines, "буфер в лимите");

        // MAM хвост не должен обрезаться
        let mam_survivors: Vec<&String> = buf
            .messages
            .iter()
            .filter(|m| m.contains("mam "))
            .collect();
        assert_eq!(
            mam_survivors.len(),
            pre_mam_count,
            "все MAM выжили после load_history_since: {}",
            mam_survivors.len()
        );

        // Хронология: stamps неубывающие
        let stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "хронология: {} > {}",
                stamps[i - 1],
                stamps[i]
            );
        }
    }

    /// Догрузка истории при скролле (try_auto_load_more).
    #[test]
    fn test_history_try_auto_load_more() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-talm-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 100 сообщений (timestamp 100..199)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..200 {
                h.insert_with_ids(
                    "me@test",
                    "eve@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let jid: Jid = "eve@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("eve@test");
        app.buffers.max_lines = 50;
        app.buffers.buffers[buf_idx].set_max_lines(50);

        // Загружаем первые 50 (последние — offset=0)
        app.load_history_at_offset("eve@test", buf_idx, 50, 0);
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 50);

        // Добавляем 5 MAM (свежее SQLite)
        for ts in 200i64..205 {
            app.handle_xmpp_event(make_mam_msg(&jid, &format!("mam {ts}"), ts));
        }
        // Сейчас в буфере: 50 SQLite + 5 MAM = 55 > max=50
        // overflow должен был срезать 5 самых старых SQLite
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 50);

        // Устанавливаем scroll наверх (имитируем скролл вверх)
        app.buffers.buffers[buf_idx].set_scroll(49);

        // Вызываем try_auto_load_more — он должен догрузить ещё SQLite
        let pre_len = app.buffers.buffers[buf_idx].messages.len();
        app.try_auto_load_more(Some(20)); // chat_height=20

        // Догрузка должна добавить сообщения (если scroll наверху)
        let post_len = app.buffers.buffers[buf_idx].messages.len();
        assert!(
            post_len >= pre_len,
            "догрузка должна добавить сообщения или ничего: {} → {}",
            pre_len,
            post_len
        );

        // MAM хвост не должен быть обрезан
        let mam_survivors: Vec<&String> = app.buffers.buffers[buf_idx]
            .messages
            .iter()
            .filter(|m| m.contains("mam "))
            .collect();
        assert_eq!(
            mam_survivors.len(),
            5,
            "все 5 MAM выжили после догрузки"
        );

        // Буфер не превышает max_lines
        assert!(
            app.buffers.buffers[buf_idx].messages.len() <= 50,
            "буфер {} <= 50",
            app.buffers.buffers[buf_idx].messages.len()
        );
    }

    /// try_auto_load_more не срабатывает, когда scroll не наверху.
    #[test]
    fn test_history_try_auto_load_more_no_scroll() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-talm2-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            for ts in 100i64..120 {
                h.insert_with_ids(
                    "me@test",
                    "frank@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("frank@test");
        app.buffers.buffers[buf_idx].set_max_lines(50);

        // Загружаем 20
        app.load_history_at_offset("frank@test", buf_idx, 20, 0);

        // Scroll внизу (0) — try_auto_load_more не должен ничего делать
        app.buffers.buffers[buf_idx].set_scroll(0);
        let pre_len = app.buffers.buffers[buf_idx].messages.len();
        app.try_auto_load_more(Some(10));
        let post_len = app.buffers.buffers[buf_idx].messages.len();
        assert_eq!(
            pre_len, post_len,
            "догрузка не должна сработать при scroll=0: {} → {}",
            pre_len, post_len
        );
    }

    /// Множественные вызовы load_history_at_offset с разными offset.
    #[test]
    fn test_history_multiple_loads_at_offset() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-mlo-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 30 сообщений (timestamp 100..129)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..130 {
                h.insert_with_ids(
                    "me@test",
                    "grace@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let _jid: Jid = "grace@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("grace@test");
        app.buffers.buffers[buf_idx].set_max_lines(100);

        // 1-й вызов: offset=0, limit=10 — 10 последних
        let (count1, _) = app.load_history_at_offset("grace@test", buf_idx, 10, 0);
        assert_eq!(count1, 10, "первая загрузка: 10 сообщений");
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 10);

        // 2-й вызов: offset=10, limit=10 — следующие 10 (старее)
        let (count2, _) = app.load_history_at_offset("grace@test", buf_idx, 10, 10);
        assert_eq!(count2, 10, "вторая загрузка: 10 сообщений");
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 20);

        // Хронология не нарушена
        let stamps: Vec<i64> = app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter_map(|s| *s)
            .collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "хронология после множественных загрузок: {} > {}",
                stamps[i - 1],
                stamps[i]
            );
        }

        // 3-й вызов: offset=20, limit=10 — последние 10 (самые старые)
        let (count3, _) = app.load_history_at_offset("grace@test", buf_idx, 10, 20);
        assert_eq!(count3, 10, "третья загрузка: 10 сообщений");
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 30);
    }

    /// visible_window корректна после prepend_stamped и insert_at.
    #[test]
    fn test_visible_window_after_history_ops() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-vw-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            for ts in 100i64..120 {
                h.insert_with_ids(
                    "me@test",
                    "heidi@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("heidi@test");
        app.buffers.buffers[buf_idx].set_max_lines(30);

        // Загружаем 20 SQLite
        app.load_history_at_offset("heidi@test", buf_idx, 20, 0);
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 20);

        let buf = &mut app.buffers.buffers[buf_idx];

        // scroll=0 (внизу) — visible_window показывает последние
        buf.set_scroll(0);
        let (start, end) = buf.visible_window(10);
        assert_eq!(end, 20, "end = len (20) при scroll=0");
        assert_eq!(start, 10, "start = len - height (20-10=10)");

        // scroll=5 — visible_window сдвинута вверх
        buf.set_scroll(5);
        let (start2, end2) = buf.visible_window(10);
        assert_eq!(end2, 15, "end = len - scroll (20-5=15)");
        assert_eq!(start2, 5, "start = end - height (15-10=5)");

        // После prepend_stamped scroll не должен уехать
        let mut app = app; // back to mut app
        let jid: Jid = "heidi@test".parse().unwrap();
        app.handle_xmpp_event(make_mam_msg(&jid, "mam 200", 200));
        let buf = &app.buffers.buffers[buf_idx];
        assert!(
            buf.scroll <= buf.messages.len(),
            "scroll {} ≤ len {} после insert_at",
            buf.scroll,
            buf.messages.len()
        );
    }

    /// Push + prepend + insert_at — сложный сценарий, все overflow корректны.
    #[test]
    fn test_complex_push_prepend_insert_overflow() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-cplx-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite пустая — наполним после push/MAM
        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history.clone()),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let jid: Jid = "ivan@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("ivan@test");
        app.buffers.buffers[buf_idx].set_max_lines(20);

        // 1. Push 5 живых (stamp=None) напрямую в буфер, минуя handle_xmpp_event
        let now_ts = app.now_formatted();
        {
            let buf = &mut app.buffers.buffers[buf_idx];
            for i in 0..5 {
                buf.push(format!("[{now_ts}] <me> live {i}"));
            }
        }
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 5);

        // Наполняем SQLite 15 сообщениями (timestamp 100..114)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..115 {
                h.insert_with_ids(
                    "me@test",
                    "ivan@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        // 2. Загружаем 15 SQLite — prepend_stamped
        app.load_history_at_offset("ivan@test", buf_idx, 15, 0);
        // Сейчас: 15 SQLite + 5 живых = 20 (ровно max_lines)
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 20);

        // 3. Вставляем 3 MAM (timestamp 200..202) через insert_at
        for ts in 200i64..203 {
            app.handle_xmpp_event(make_mam_msg(&jid, &format!("mam {ts}"), ts));
        }
        // Сейчас: overflow 3 → 3 SQLite с головы удалены, 3 MAM вставлены в конец.
        // Итого: 12 SQLite + 5 живых + 3 MAM = 20
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 20);

        // 4. Push ещё 1 живое
        let now_ts2 = app.now_formatted();
        app.buffers.buffers[buf_idx].push(format!("[{now_ts2}] <me> live extra"));
        // overflow 1 → 1 SQLite с головы удалён
        // Итого: 11 SQLite + 5 живых + 3 MAM + 1 live = 20
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 20);

        let buf = &app.buffers.buffers[buf_idx];

        // Все MAM выжили
        for ts in 200i64..203 {
            assert!(
                buf.messages.iter().any(|m| m.contains(&format!("mam {ts}"))),
                "MAM {ts} выжил"
            );
        }

        // Все живые выжили
        for i in 0..5 {
            assert!(
                buf.messages.iter().any(|m| m.contains(&format!("live {i}"))),
                "live {i} выжил"
            );
        }
        assert!(
            buf.messages.iter().any(|m| m.contains("live extra")),
            "live extra выжил"
        );

        // Хронология: SQLite (старые) → MAM → живые (None в конце)
        let stamps: Vec<Option<i64>> = buf.stamps.iter().take(buf.messages.len()).copied().collect();
        let mut seen_none = false;
        for (i, &s) in stamps.iter().enumerate() {
            match s {
                None => seen_none = true,
                Some(_) => {
                    assert!(
                        !seen_none,
                        "штампованное сообщение после живого на индексе {i}: stamps={stamps:?}"
                    );
                }
            }
        }
    }

    /// End-to-end: OwnMessage (отправленное) и live Message (входящее)
    /// попадают в буфер и видны в visible_window.
    #[test]
    fn test_live_and_own_messages_visible() {
        use crate::history::History;

        let dir = TempDir::with_prefix("xmpp-tui-e2e-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));
        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let peer: Jid = "alice@test/res".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("alice@test");

        // Симулируем отправку: OwnMessage без stamp (живое)
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: peer.clone(),
            body: "hello from me".into(),
            stamp: None,
        });

        // Симулируем входящее: Message без stamp (живое)
        let mut msg = xmpp_parsers::message::Message::new(Some(peer.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "hello back".into());
        app.handle_xmpp_event(XmppEvent::Message(
            msg,
            peer.clone(),
            None, // живое
        ));

        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            2,
            "два сообщения в буфере"
        );

        // visible_window на дне показывает последние 10 (если height=10)
        app.buffers.buffers[buf_idx].set_scroll(0);
        let (start, end) = app.buffers.buffers[buf_idx].visible_window(10);
        assert_eq!(start, 0, "visible_window start при height=10");
        assert_eq!(end, 2, "visible_window end = len = 2");

        // Проверяем, что оба сообщения в окне
        let buf = &app.buffers.buffers[buf_idx];
        let visible = &buf.messages[start..end];
        assert!(
            visible.iter().any(|m| m.contains("hello from me")),
            "отправленное сообщение в окне"
        );
        assert!(
            visible.iter().any(|m| m.contains("hello back")),
            "входящее сообщение в окне"
        );
    }

    // ===================================================================
    // Дополнительные тесты загрузки данных (немамные)
    // ===================================================================

    use crate::buffer::Buffer as Buf;

    /// prepend_stamped не управляет оверфловом — все сообщения сохраняются.
    #[test]
    fn test_buffer_prepend_stamped_overflow_head() {
        let mut buf = Buf::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(5);

        // Заполняем 5 сообщениями (a, b, c, d, e)
        for ch in 'a'..='e' {
            buf.push_stamped(format!("{ch}"), None);
        }
        assert_eq!(buf.messages.len(), 5);

        // prepend_stamped 3 — без оверфлова все выживают
        for ch in 'x'..='z' {
            buf.prepend_stamped(format!("{ch}"), None);
        }

        // Все 8 сообщений на месте (prepend_stamped не дpаïнит)
        assert_eq!(buf.messages.len(), 8);
        assert!(buf.messages.iter().any(|m| m.contains('x')));
        assert!(buf.messages.iter().any(|m| m.contains('y')));
        assert!(buf.messages.iter().any(|m| m.contains('z')));
        assert!(buf.messages.iter().any(|m| m.contains('a')));
        assert!(buf.messages.iter().any(|m| m.contains('b')));
        assert!(buf.messages.iter().any(|m| m.contains('c')));
        assert!(buf.messages.iter().any(|m| m.contains('d')));
        assert!(buf.messages.iter().any(|m| m.contains('e')));
    }

    /// insert_at при полном буфере: вставка не теряет сообщения,
    /// оверфлов — удаление с головы (в insert_at пока сохранён).
    #[test]
    fn test_buffer_insert_at_overflow_head() {
        let mut buf = Buf::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(6);

        // Заполняем 5 сообщений с timestamp 0..4
        for ts in 0..5 {
            let pos = buf.find_insert_pos(ts);
            buf.insert_at(pos, format!("msg {ts}"), Some(ts));
        }
        assert_eq!(buf.messages.len(), 5);

        // Вставляем 6-е с ts=5 — 6 <= max_lines, оверфлова нет
        let pos = buf.find_insert_pos(5);
        buf.insert_at(pos, "msg 5".into(), Some(5));
        assert_eq!(buf.messages.len(), 6);
    }

    /// push_stamped переполняет буфер — удаляются самые старые с головы.
    #[test]
    fn test_buffer_push_overflow_head() {
        let mut buf = Buf::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(4);

        for i in 0..4 {
            buf.push_stamped(format!("old {i}"), Some(i));
        }
        assert_eq!(buf.messages.len(), 4);

        // push 2 новых
        buf.push_stamped("new 0".into(), Some(100));
        buf.push_stamped("new 1".into(), Some(101));
        // overflow: 2 самых старых (old 0, old 1) вытеснены
        assert_eq!(buf.messages.len(), 4);
        assert!(buf.messages.iter().any(|m| m.contains("old 2")));
        assert!(buf.messages.iter().any(|m| m.contains("old 3")));
        assert!(buf.messages.iter().any(|m| m.contains("new 0")));
        assert!(buf.messages.iter().any(|m| m.contains("new 1")));
        assert!(!buf.messages.iter().any(|m| m.contains("old 0")));
        assert!(!buf.messages.iter().any(|m| m.contains("old 1")));
    }

    /// load_history_since с уже существующими живыми сообщениями.
    #[test]
    fn test_history_load_since_with_existing_live() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlslive-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 3 сообщения (timestamp 100..102)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..103 {
                h.insert_with_ids(
                    "me@test",
                    "carol@test",
                    &format!("sql {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("carol@test");
        app.buffers.buffers[buf_idx].set_max_lines(10);

        // Добавляем 2 живых (stamp=None)
        let now_ts = app.now_formatted();
        app.buffers.buffers[buf_idx]
            .push(format!("[{now_ts}] <me> live 0"));
        app.buffers.buffers[buf_idx]
            .push(format!("[{now_ts}] <me> live 1"));
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 2);

        // Загружаем историю за последние 1440 минут (сутки)
        // load_history_since — приватный, используем activate_buffer через обход
        app.ui.history_auto_load_minutes = 1440;
        app.load_history_since(buf_idx, "carol@test", 1440);

        let buf = &app.buffers.buffers[buf_idx];
        // Должны быть: 3 SQLite + 2 живых = 5 (с учетом dedup)
        assert_eq!(buf.messages.len(), 5, "буфер: 3 SQLite + 2 живых");

        // Живые в хвосте
        let live_positions: Vec<usize> = buf
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.contains("live"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(live_positions.len(), 2, "оба живых на месте");
        // Живые должны быть после SQLite
        for pos in live_positions {
            assert!(pos >= 3, "живое на позиции {pos} >= 3 (после SQLite)");
        }
    }

    /// Дедупликация в load_history_since: уже загруженные сообщения
    /// не вставляются повторно.
    #[test]
    fn test_history_load_since_seen_dedup() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlsdedup-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 5 сообщений (timestamp 100..104)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..105 {
                h.insert_with_ids(
                    "me@test",
                    "dave@test",
                    &format!("dup body {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("dave@test");
        app.buffers.buffers[buf_idx].set_max_lines(20);

        // Первая загрузка: 5 сообщений
        app.load_history_at_offset("dave@test", buf_idx, 5, 0);
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 5);

        // Вторая загрузка (с другого offset) — содержит те же сообщения
        app.load_history_since(buf_idx, "dave@test", 1440 * 365);

        // Дедупликация не должна добавить дубликаты (5 существующих + 0 новых = 5)
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            5,
            "дедупликация: размер не изменился"
        );
    }

    /// load_history_at_offset: повторный вызов с тем же offset не дублирует.
    #[test]
    fn test_history_load_at_offset_seen_dedup() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlodup-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            for ts in 100i64..110 {
                h.insert_with_ids(
                    "me@test",
                    "eve@test",
                    &format!("msg {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("eve@test");
        app.buffers.buffers[buf_idx].set_max_lines(20);

        // Первый вызов
        let (c1, _) = app.load_history_at_offset("eve@test", buf_idx, 10, 0);
        assert_eq!(c1, 10);

        // Второй вызов — все те же сообщения, dedup не вставит
        let (c2, _) = app.load_history_at_offset("eve@test", buf_idx, 10, 0);
        assert_eq!(c2, 10, "все 10 есть — загружены, но dedup не вставит");
        // Буфер не вырос (10 уже было, все пропущены seen)
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            10,
            "размер не удвоился после повторной загрузки"
        );
    }

    /// Множественные вызовы load_history_at_offset с разными offset —
    /// без дубликатов между вызовами.
    #[test]
    fn test_history_load_at_offset_no_duplicates_across_calls() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlonodup-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 10 сообщений (timestamp 100..109)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..110 {
                h.insert_with_ids(
                    "me@test",
                    "faythe@test",
                    &format!("msg {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("faythe@test");
        app.buffers.buffers[buf_idx].set_max_lines(20);

        // offset=0: последние 5
        app.load_history_at_offset("faythe@test", buf_idx, 5, 0);
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 5);

        // offset=5: следующие 5 (более старые)
        app.load_history_at_offset("faythe@test", buf_idx, 5, 5);
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            10,
            "все 10 без дубликатов"
        );

        // offset=0 опять: не должно добавить дубликаты (все уже есть)
        let (c, _) = app.load_history_at_offset("faythe@test", buf_idx, 5, 0);
        assert_eq!(c, 5, "запрошено 5, все уже есть");
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            10,
            "размер не изменился после повторного offset=0"
        );
    }

    /// load_history_if_empty не загружает, если буфер непуст.
    #[test]
    fn test_history_load_if_empty_skipped_nonempty() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlie-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@test",
                "grace@test",
                "should not appear",
                history::Direction::Incoming,
                100,
                &[MessageId::new("hlie-1", IdKind::Origin)],
            )
            .expect("insert");
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("grace@test");
        // Уже есть сообщение в буфере
        app.buffers.buffers[buf_idx]
            .push("already here".into());
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 1);

        app.load_history_if_empty(buf_idx);
        // Буфер не должен измениться
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 1);
        assert!(
            app.buffers.buffers[buf_idx].messages[0].contains("already here")
        );
    }

    /// load_history_if_empty загружает в пустой буфер.
    #[test]
    fn test_history_load_if_empty_loads_on_empty() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlie2-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@test",
                "heidi@test",
                "loaded by if_empty",
                history::Direction::Incoming,
                100,
                &[MessageId::new("hlie2-1", IdKind::Origin)],
            )
            .expect("insert");
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("heidi@test");
        assert!(app.buffers.buffers[buf_idx].messages.is_empty());

        app.load_history_if_empty(buf_idx);
        assert!(!app.buffers.buffers[buf_idx].messages.is_empty());
        assert!(
            app.buffers.buffers[buf_idx]
                .messages
                .iter()
                .any(|m| m.contains("loaded by if_empty"))
        );
    }

    /// try_auto_load_more не падает, когда истории для JID нет.
    #[test]
    fn test_history_try_auto_load_more_no_history() {
        let dir = TempDir::with_prefix("xmpp-tui-talmnh-").unwrap();
        let history = Arc::new(Mutex::new(
            crate::history::History::open_at(dir.path()).expect("test history"),
        ));

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;

        let buf_idx = app.buffers.get_or_create_chat("ivan@test");
        app.buffers.buffers[buf_idx].set_max_lines(10);

        // Добавляем пару сообщений, чтобы не было пусто
        app.buffers.buffers[buf_idx]
            .push("msg 1".into());
        app.buffers.buffers[buf_idx]
            .push("msg 2".into());

        // Scroll наверх
        app.buffers.buffers[buf_idx].set_scroll(1);

        // Не должно паниковать
        app.try_auto_load_more(Some(5));
        // Буфер не изменился (истории нет)
        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 2);
    }

    /// oldest_stamp не обновляется внутри Buffer (это делают вызывающие
    /// коды: load_history_since, load_history_at_offset, event handlers).
    /// Тест проверяет, что методы Buffer не сбрасывают oldest_stamp.
    #[test]
    fn test_buffer_oldest_stamp_preserved() {
        let mut buf = Buf::new(0, BufferKind::Chat, None, "t".into());
        buf.oldest_stamp = Some(200);

        // prepend_stamped не сбрасывает
        buf.prepend_stamped("msg 1".into(), Some(200));
        assert_eq!(buf.oldest_stamp, Some(200), "prepend_stamped не сбросил");

        // insert_at не сбрасывает
        buf.insert_at(buf.find_insert_pos(100), "msg 0".into(), Some(100));
        assert_eq!(buf.oldest_stamp, Some(200), "insert_at не сбросил");

        // push_stamped не сбрасывает
        buf.push_stamped("msg new".into(), Some(300));
        assert_eq!(buf.oldest_stamp, Some(200), "push_stamped не сбросил");
    }

    /// load_history_at_offset обновляет oldest_stamp.
    #[test]
    fn test_history_load_at_offset_updates_oldest_stamp() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-hlosts-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 3 сообщения (timestamp 100..102)
        {
            let h = history.lock().unwrap();
            for ts in 100i64..103 {
                h.insert_with_ids(
                    "me@test",
                    "mallory@test",
                    &format!("msg {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history.clone()),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("mallory@test");
        assert!(
            app.buffers.buffers[buf_idx].oldest_stamp.is_none()
        );

        app.load_history_at_offset("mallory@test", buf_idx, 3, 0);
        // oldest_stamp должен стать 100 (самое старое из загруженных)
        assert_eq!(
            app.buffers.buffers[buf_idx].oldest_stamp,
            Some(100),
            "oldest_stamp = 100"
        );

        // Догружаем ещё более старые (offset=3) — oldest_stamp должен уменьшиться
        // Добавляем ещё сообщения в SQLite
        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@test",
                "mallory@test",
                "msg 99",
                history::Direction::Incoming,
                99,
                &[MessageId::new("sql-99", IdKind::Origin)],
            )
            .expect("insert");
        }
        app.load_history_at_offset("mallory@test", buf_idx, 1, 3);
        assert_eq!(
            app.buffers.buffers[buf_idx].oldest_stamp,
            Some(99),
            "oldest_stamp = 99"
        );
    }

    /// scroll корректируется после загрузки истории (не выходит за len).
    #[test]
    fn test_scroll_clamped_after_load() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-scroll-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        {
            let h = history.lock().unwrap();
            for ts in 100i64..120 {
                h.insert_with_ids(
                    "me@test",
                    "nancy@test",
                    &format!("msg {ts}"),
                    history::Direction::Incoming,
                    ts,
                    &[MessageId::new(&format!("sql-{ts}"), IdKind::Origin)],
                )
                .expect("insert");
            }
        }

        let mut app = App::new(
            "me@test".into(),
            None,
            UiConfig::default(),
            crate::theme::Theme::edge(),
            false,
            Some(history),
        );
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);

        let buf_idx = app.buffers.get_or_create_chat("nancy@test");

        // Устанавливаем scroll > len (например, 999)
        app.buffers.buffers[buf_idx].set_scroll(999);
        // После загрузки scroll должен быть скорректирован
        app.load_history_at_offset("nancy@test", buf_idx, 5, 0);
        let buf = &app.buffers.buffers[buf_idx];
        assert!(
            buf.scroll < buf.messages.len(),
            "scroll {} < len {}",
            buf.scroll,
            buf.messages.len()
        );

        // scroll_to_top после загрузки
        app.buffers.buffers[buf_idx].set_scroll(999);
        app.buffers.buffers[buf_idx].scroll_to_top();
        assert_eq!(
            app.buffers.buffers[buf_idx].scroll,
            app.buffers.buffers[buf_idx].messages.len().saturating_sub(1),
            "scroll_to_top = len-1"
        );

        // scroll_to_bottom после загрузки
        app.buffers.buffers[buf_idx].set_scroll(999);
        app.buffers.buffers[buf_idx].scroll_to_bottom();
        assert_eq!(
            app.buffers.buffers[buf_idx].scroll,
            0,
            "scroll_to_bottom = 0"
        );
    }


    // ── MUC MAM scroll loading ─────────────────────────────

    #[test]
    fn test_muc_room_message_clears_exhausted() {
        let mut app = make_app();
        let room = "room@conference.test";
        let jid: Jid = room.parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: true,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.is_exhausted(room));

        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "alice".into(),
            body: "archive msg".into(),
            stamp: Some(1_000_000),
        });
        assert!(
            !app.mam_engine.is_exhausted(room),
            "RoomMessage со stamp снимает exhausted"
        );
    }

    #[test]
    fn test_muc_room_message_live_clears_exhausted() {
        let mut app = make_app();
        let room = "room@conference.test";
        let jid: Jid = room.parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: true,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.is_exhausted(room));

        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "bob".into(),
            body: "live msg".into(),
            stamp: None,
        });
        assert!(
            !app.mam_engine.is_exhausted(room),
            "живое RoomMessage снимает exhausted"
        );
    }

    #[test]
    fn test_muc_room_message_sets_oldest_stamp() {
        let mut app = make_app();
        let room = "room@conference.test";
        let buf_idx = app.buffers.get_or_create_muc(room);

        assert_eq!(app.buffers.buffers[buf_idx].oldest_stamp, None);

        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "alice".into(),
            body: "first".into(),
            stamp: Some(500),
        });
        assert_eq!(
            app.buffers.buffers[buf_idx].oldest_stamp,
            Some(500),
        );

        // Более старый stamp
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "bob".into(),
            body: "older".into(),
            stamp: Some(100),
        });
        assert_eq!(
            app.buffers.buffers[buf_idx].oldest_stamp,
            Some(100),
        );
    }

    #[test]
    fn test_muc_room_message_chronological_insert() {
        let mut app = make_app();
        let room = "room@conference.test";
        let buf_idx = app.buffers.get_or_create_muc(room);

        // Живые — в конец
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "alice".into(),
            body: "live later".into(),
            stamp: None,
        });
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "bob".into(),
            body: "live earlier".into(),
            stamp: None,
        });

        // MAM со старым stamp — хронологически первым
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "carol".into(),
            body: "mam old".into(),
            stamp: Some(100),
        });

        let msgs = &app.buffers.buffers[buf_idx].messages;
        assert!(
            msgs[0].contains("mam old"),
            "MAM-сообщение первое (самое старое): {:?}",
            msgs
        );
    }

    #[test]
    fn test_muc_try_auto_load_more_not_blocked_by_exhausted() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let room = "room@conference.test";
        let jid: Jid = room.parse().unwrap();
        let buf_idx = app.buffers.get_or_create_muc(room);
        app.buffers.activate(buf_idx);

        app.buffers.push_message(buf_idx, "[00:00] <alice> hello".into());
        app.buffers.buffers[buf_idx].oldest_stamp = Some(1_000_000);

        // Запускаем MAM Latest → exhausted
        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: true,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.is_exhausted(room));

        // RoomMessage со stamp снимает exhausted
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room.into(),
            nick: "alice".into(),
            body: "archive msg".into(),
            stamp: Some(500_000),
        });

        // Скролл наверх
        let top = app.buffers.buffers[buf_idx].messages.len().saturating_sub(1);
        app.buffers.buffers[buf_idx].set_scroll(top);
        app.try_auto_load_more(Some(5));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter().any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "должен отправить MAM-запрос после снятия exhausted: {cmds:?}"
        );
    }

    // ── Concurrent / multi-buffer MAM sessions ──────────────

    #[test]
    fn test_two_independent_mam_sessions() {
        let mut app = make_app();
        let alice: Jid = "alice@test".parse().unwrap();
        let bob: Jid = "bob@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: alice.clone(),
            until: None,
            groupchat: false,
        });
        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: bob.clone(),
            until: None,
            groupchat: false,
        });
        assert!(app.mam_engine.has_session("alice@test"));
        assert!(app.mam_engine.has_session("bob@test"));

        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(alice.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("alice@test"));
        assert!(app.mam_engine.has_session("bob@test"));
        assert!(app.mam_engine.is_exhausted("alice@test"));
        assert!(!app.mam_engine.is_exhausted("bob@test"));

        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(bob),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("bob@test"));
        assert!(app.mam_engine.is_exhausted("bob@test"));
    }

    #[test]
    fn test_mam_session_independent_clear_exhausted() {
        let mut app = make_app();
        let alice: Jid = "alice@test".parse().unwrap();
        let bob: Jid = "bob@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: alice.clone(),
            until: None,
            groupchat: false,
        });
        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: bob.clone(),
            until: None,
            groupchat: false,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(alice),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(bob),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.is_exhausted("alice@test"));
        assert!(app.mam_engine.is_exhausted("bob@test"));

        app.handle_xmpp_event(XmppEvent::Message(
            {
                let mut msg = xmpp_parsers::message::Message::new(
                    Some("alice@test".parse().unwrap()),
                );
                msg.bodies
                    .insert(xmpp_parsers::message::Lang::default(), "hi".into());
                msg
            },
            "alice@test".parse().unwrap(),
            Some(1_000_000),
        ));
        assert!(!app.mam_engine.is_exhausted("alice@test"));
        assert!(app.mam_engine.is_exhausted("bob@test"));
    }

    #[test]
    fn test_older_completion_does_not_exhaust() {
        let mut app = make_app();
        let jid: Jid = "friend@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Older {
            jid: jid.clone(),
            from: 500,
            groupchat: false,
        });
        assert!(app.mam_engine.has_session("friend@test"));

        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("friend@test"));
        // Older не входит в список exhaust-режимов
        assert!(!app.mam_engine.is_exhausted("friend@test"));
    }

    #[test]
    fn test_older_interrupted_does_not_exhaust() {
        let mut app = make_app();
        let jid: Jid = "friend@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Older {
            jid: jid.clone(),
            from: 500,
            groupchat: false,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("friend@test"));
        assert!(!app.mam_engine.is_exhausted("friend@test"));
    }

    #[test]
    fn test_mam_finished_no_cursor_finishes_session() {
        let mut app = make_app();
        let jid: Jid = "room@conference.test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: true,
        });
        assert!(app.mam_engine.has_session("room@conference.test"));

        // target=None — игнорируется
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: None,
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.has_session("room@conference.test"));

        // target=Some, complete=false, без курсоров — finish_session(true)
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("room@conference.test"));
        // SyncAll: complete=true → exhaust, но тут complete=false → не exhaust
        assert!(!app.mam_engine.is_exhausted("room@conference.test"));
    }

    #[test]
    fn test_mam_finished_no_cursor_time_range() {
        let mut app = make_app();
        let jid: Jid = "friend@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 100,
            oldest: 200,
            groupchat: false,
        });
        assert!(app.mam_engine.has_session("friend@test"));

        // incomplete без курсора → finish_session(true) → exhausted
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("friend@test"));
        assert!(app.mam_engine.is_exhausted("friend@test"));
    }

    #[test]
    fn test_gap_fill_trigger_in_try_auto_load_more() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let jid = "friend@test";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.buffers.activate(buf_idx);

        app.handle_xmpp_event(make_mam_msg(
            &"friend@test".parse::<Jid>().unwrap(),
            "old msg",
            100,
        ));
        app.handle_xmpp_event(make_mam_msg(
            &"friend@test".parse::<Jid>().unwrap(),
            "new msg",
            1_000_000,
        ));
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);

        // gap_fill_days=7, разрыв ~11.5 дней > 7
        app.mam_engine = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });

        let top = app.buffers.buffers[buf_idx].messages.len().saturating_sub(1);
        app.buffers.buffers[buf_idx].set_scroll(top);
        app.try_auto_load_more(Some(2));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter().any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "gap > gap_fill_days должен вызвать Expand: {cmds:?}"
        );
    }

    #[test]
    fn test_gap_fill_not_triggered_small_gap() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let jid = "friend@test";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.buffers.activate(buf_idx);

        app.handle_xmpp_event(make_mam_msg(
            &"friend@test".parse::<Jid>().unwrap(),
            "old msg",
            1_000_000,
        ));
        app.handle_xmpp_event(make_mam_msg(
            &"friend@test".parse::<Jid>().unwrap(),
            "new msg",
            1_000_100,
        ));
        app.buffers.buffers[buf_idx].oldest_stamp = Some(1_000_000);

        app.mam_engine = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });

        let top = app.buffers.buffers[buf_idx].messages.len().saturating_sub(1);
        app.buffers.buffers[buf_idx].set_scroll(top);
        app.try_auto_load_more(Some(2));

        // Малый gap не вызывает gap-fill (первая ветка try_auto_load_more
        // с gap detection), но scroll-up отправляет MAM через вторую ветку
        // (count < limit → Expand/Older). Проверяем, что команда ушла.
        // Сессия может быть Expand (если есть oldest_stamp) или Older.
        assert!(
            app.mam_engine.has_session(jid) || app.mam_engine.is_expanding(jid),
            "scroll-up при малом gap всё равно шлёт MAM-запрос"
        );
    }

    #[test]
    fn test_interleaved_mam_two_rooms() {
        let mut app = make_app();
        let room_a = "alpha@conference.test";
        let room_b = "beta@conference.test";

        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room_a.into(),
            nick: "alice".into(),
            body: "in alpha".into(),
            stamp: Some(100),
        });
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room_b.into(),
            nick: "bob".into(),
            body: "in beta".into(),
            stamp: Some(200),
        });
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: room_a.into(),
            nick: "alice".into(),
            body: "also in alpha".into(),
            stamp: Some(300),
        });

        let buf_a = app.buffers.find_by_jid(room_a).unwrap();
        let buf_b = app.buffers.find_by_jid(room_b).unwrap();

        assert_eq!(app.buffers.buffers[buf_a].messages.len(), 2);
        assert_eq!(app.buffers.buffers[buf_b].messages.len(), 1);
        assert_eq!(app.buffers.buffers[buf_a].oldest_stamp, Some(100));
        assert_eq!(app.buffers.buffers[buf_b].oldest_stamp, Some(200));
    }

    #[test]
    fn test_clear_jid_state_removes_exhausted_and_session() {
        let mut app = make_app();
        let jid: Jid = "friend@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        assert!(app.mam_engine.is_exhausted("friend@test"));

        app.mam_engine.clear_jid_state("friend@test");
        assert!(!app.mam_engine.is_exhausted("friend@test"));
        assert!(!app.mam_engine.has_session("friend@test"));

        let result = app.mam_engine.handle_command(MamUserCmd::Latest {
            jid,
            until: None,
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1);
        assert!(app.mam_engine.has_session("friend@test"));
    }

    #[test]
    fn test_older_with_non_zero_from() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);
        app.mam_engine.set_min_messages(0);

        let jid = "friend@test";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.buffers.activate(buf_idx);

        app.handle_xmpp_event(make_mam_msg(
            &"friend@test".parse::<Jid>().unwrap(),
            "the msg",
            500,
        ));
        assert_eq!(app.buffers.buffers[buf_idx].oldest_stamp, Some(500));

        let top = app.buffers.buffers[buf_idx].messages.len().saturating_sub(1);
        app.buffers.buffers[buf_idx].set_scroll(top);
        app.try_auto_load_more(Some(2));

        let cmds = drain_commands(&mut cmd_rx);
        if let Some(XmppCommand::RequestMam {
            end: Some(end_ts),
            groupchat: false,
            ..
        }) = cmds.iter().find(|c| matches!(c, XmppCommand::RequestMam { .. }))
        {
            assert!(*end_ts <= 500, "Older/Expand end ≤ oldest_stamp: {end_ts}");
        } else {
            assert!(!cmds.is_empty(), "должна быть команда: {cmds:?}");
        }
    }

    #[test]
    fn test_latest_interrupted_exhausts() {
        let mut app = make_app();
        let jid: Jid = "friend@test".parse().unwrap();

        app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        // Latest incomplete → finish_session(true) → exhausted
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid.clone()),
            rsm_after: Some("cursor".into()),
            rsm_first: None,
            stable: true,
        });
        assert!(!app.mam_engine.has_session("friend@test"));
        assert!(app.mam_engine.is_exhausted("friend@test"));
    }

    #[test]
    fn test_load_history_at_offset_empty() {
        let mut app = make_app();
        let jid = "nobody@test";
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.buffers.activate(buf_idx);

        let (count, newest) = app.load_history_at_offset(jid, buf_idx, 50, 0);
        assert_eq!(count, 0);
        assert_eq!(newest, None);
    }

    #[test]
    fn test_load_history_at_offset_no_history_engine() {
        let mut app = make_app();
        app.history = None;
        let jid = "someone@test";
        let buf_idx = app.buffers.get_or_create_chat(jid);

        let (count, newest) = app.load_history_at_offset(jid, buf_idx, 50, 0);
        assert_eq!(count, 0);
        assert_eq!(newest, None);
    }

    // ===================================================================
    // XmppEvent::MamError (условия — RFC 6120 §8.3.3): отказ архива в приложении
    // ===================================================================

    /// Буфер + живая сессия выгрузки, ничего не отправляем наружу.
    fn failing_archive(jid_str: &str) -> (App, Jid, usize) {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = jid_str.parse().unwrap();
        let buf_idx = setup_buffer_no_mam(&mut app, jid_str);
        app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        (app, jid, buf_idx)
    }

    /// Отказ сервера обязан донести причину. Прежняя ветка молчала: станza
    /// `<iq type='error'/>` не имела разобранного `<error/>`, и пользователь
    /// видел «✓ Архив загружен.» там, где архив отказал.
    #[test]
    fn t_mam_error_names_the_reason_in_the_conversation() {
        let (mut app, jid, buf_idx) = failing_archive("alice@test");

        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(jid),
            reason: "forbidden".into(),
        });

        let lines = app.buffers.buffers[buf_idx].messages.join("\n");
        assert!(
            lines.contains("Архив недоступен") && lines.contains("forbidden"),
            "причина отказа обязана быть в ленте, иначе остаётся только лог: {lines:?}"
        );
        assert!(
            !lines.contains("✓ Архив загружен"),
            "отказ не имеет права выглядеть удачной выгрузкой: {lines:?}"
        );
    }

    /// Сессия снимается, а архив НЕ помечается пройденным: иначе следующая
    /// попытка была бы невозможна до `/mam reset`.
    #[test]
    fn t_mam_error_releases_the_session_and_allows_a_retry() {
        let (mut app, jid, _) = failing_archive("alice@test");

        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(jid.clone()),
            reason: "service-unavailable".into(),
        });
        assert!(
            !app.mam_engine.has_session("alice@test"),
            "неснятая сессия означала бы, что движок ждёт fin от запроса, \
             который сервер уже отверг"
        );
        assert!(
            !app.mam_engine.is_exhausted("alice@test"),
            "`exhausted` значит «дошли до начала архива» — после отказа это ложь"
        );

        let again = app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid,
            groupchat: false,
        });
        assert_eq!(
            again.commands.len(),
            1,
            "после отказа выгрузка обязана быть возможной снова"
        );
    }

    /// Статус идёт в буфер того разговора, которого коснулся отказ, а не
    /// активного: выгрузка живёт в фоне, и пользователь в это время читает
    /// другой диалог.
    #[test]
    fn t_mam_error_lands_in_its_own_buffer() {
        let (mut app, alice, alice_idx) = failing_archive("alice@test");
        let bob_idx = setup_buffer_no_mam(&mut app, "bob@test");
        app.buffers.activate(bob_idx);

        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(alice),
            reason: "policy-violation".into(),
        });

        let alice_lines = app.buffers.buffers[alice_idx].messages.join("\n");
        let bob_lines = app.buffers.buffers[bob_idx].messages.join("\n");
        assert!(
            alice_lines.contains("policy-violation"),
            "отказ обязан лечь в буфер своего собеседника: {alice_lines:?}"
        );
        assert!(
            !bob_lines.contains("Архив недоступен"),
            "чужой отказ не имеет права появляться в активном окне: {bob_lines:?}"
        );
    }

    /// Отвергнутый запрос не порождает продолжения: ни RSM-страницы, ни
    /// следующего сегмента — серверу уже всё равно.
    #[test]
    fn t_mam_error_sends_no_commands() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "alice@test".parse().unwrap();
        setup_buffer_no_mam(&mut app, "alice@test");
        app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        drain_commands(&mut cmd_rx);

        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(jid),
            reason: "not-authorized".into(),
        });
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "после отказа движок не должен слать ничего"
        );
    }

    /// Отказ без адресата (id запроса не опознан) и отказ после того, как
    /// сессия уже завершена, — молчание: рисовать «Архив недоступен» поверх
    /// удачной выгрузки значит врать задним числом.
    #[test]
    fn t_mam_error_without_a_target_or_a_session_is_silent() {
        let (mut app, jid, buf_idx) = failing_archive("alice@test");

        app.handle_xmpp_event(XmppEvent::MamError {
            target: None,
            reason: "timeout".into(),
        });
        assert!(
            !app.buffers.buffers[buf_idx]
                .messages
                .join("\n")
                .contains("Архив недоступен"),
            "отказ без адресата непонятно куда вставлять"
        );

        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(jid.clone()),
            reason: "gone".into(),
        });
        let after = app.buffers.buffers[buf_idx].messages.len();
        app.handle_xmpp_event(XmppEvent::MamError {
            target: Some(jid),
            reason: "gone".into(),
        });
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            after,
            "запоздалый отказ (сессии уже нет) не добавляет строк"
        );
    }

    // ===================================================================
    // Политика архивации (XEP-0441): чем объяснена пустая лента
    // ===================================================================

    use crate::app::{RosterEntry, RosterPresence};
    use crate::xep_0441::{ArchiveDefault, MamPrefs};

    fn policy(default: ArchiveDefault) -> MamPrefs {
        MamPrefs { default, always: vec![], never: vec![] }
    }

    /// Буфер без единого сообщения плюс живая сессия `SyncAll`: ровно то
    /// состояние, в котором человек видит пустую ленту после выгрузки.
    fn silent_archive(jid_str: &str) -> (App, Jid, usize) {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = jid_str.parse().unwrap();
        let buf_idx = setup_buffer_no_mam(&mut app, jid_str);
        app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        (app, jid, buf_idx)
    }

    /// То же для комнаты: её архив живёт на самой комнате, а предпочтения
    /// XEP-0441 описывают личный архив пользователя.
    fn silent_room_archive(room: &str) -> (App, Jid, usize) {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = room.parse().unwrap();
        let buf_idx = app.buffers.get_or_create_muc(room);
        app.buffers.activate(buf_idx);
        app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: true,
        });
        (app, jid, buf_idx)
    }

    /// Сервер отдал пустую, но полную выкладку.
    fn empty_fin(app: &mut App, jid: Jid) {
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
    }

    fn tape(app: &App, buf_idx: usize) -> String {
        app.buffers.buffers[buf_idx].messages.join("\n")
    }

    fn roster_contact(app: &mut App, jid: &str) {
        app.roster.insert(
            jid.to_string(),
            RosterEntry {
                jid: jid.into(),
                display: jid.into(),
                presence: RosterPresence::Offline,
                groups: vec![],
                roster_name: None,
            },
        );
    }

    #[test]
    fn t_an_unarchived_conversation_names_the_policy() {
        let (mut app, jid, buf_idx) = silent_archive("alice@test");
        app.mam_prefs = Some(policy(ArchiveDefault::Never));

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("не архивируется") && lines.contains("never"),
            "пустая лента обязана быть объяснена политикой: {lines:?}"
        );
    }

    /// Политика «всё пишем» не даёт права утверждать обратное: пустой архив
    /// при такой политике — просто пустой архив.
    #[test]
    fn t_a_policy_that_archives_everything_stays_silent() {
        let (mut app, jid, buf_idx) = silent_archive("alice@test");
        app.mam_prefs = Some(policy(ArchiveDefault::Always));

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("Архив загружен"),
            "иначе проверка ниже проходит на пустоте: {lines:?}"
        );
        assert!(
            !lines.contains("не архивируется"),
            "при default='always' выдумывать запрет нельзя: {lines:?}"
        );
    }

    #[test]
    fn t_a_contact_from_the_never_list_is_blamed_on_the_list() {
        let (mut app, jid, buf_idx) = silent_archive("alice@test");
        let mut prefs = policy(ArchiveDefault::Always);
        prefs.never = vec!["alice@test".into()];
        app.mam_prefs = Some(prefs);

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("не архивируется") && lines.contains("спис"),
            "дело в списке, а не в политике — так и надо прочитать: {lines:?}"
        );
    }

    #[test]
    fn t_the_roster_policy_blames_the_roster() {
        let (mut app, jid, buf_idx) = silent_archive("stranger@test");
        app.mam_prefs = Some(policy(ArchiveDefault::Roster));

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("не архивируется") && lines.contains("ростер"),
            "при default='roster' причина — отсутствие контакта в ростере: {lines:?}"
        );
    }

    #[test]
    fn t_a_contact_in_the_roster_is_not_declared_unarchived() {
        let (mut app, jid, buf_idx) = silent_archive("alice@test");
        roster_contact(&mut app, "alice@test");
        app.mam_prefs = Some(policy(ArchiveDefault::Roster));

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("Архив загружен"),
            "иначе проверка ниже проходит на пустоте: {lines:?}"
        );
        assert!(
            !lines.contains("не архивируется"),
            "контакт в ростере при default='roster' архивируется: {lines:?}"
        );
    }

    /// Пока политики нет вовсе (сервер не отвечает, не поддерживает XEP-0441,
    /// ответил невнятицей) — о пустом архиве молчим: «не архивируется» было бы
    /// утверждением без основания.
    #[test]
    fn t_an_unknown_policy_is_not_guessed_at() {
        let (mut app, jid, buf_idx) = silent_archive("alice@test");
        app.mam_prefs = None;

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("Архив загружен"),
            "иначе проверка ниже проходит на пустоте: {lines:?}"
        );
        assert!(!lines.contains("не архивируется"), "{lines:?}");
    }

    #[test]
    fn t_a_room_is_not_judged_by_the_personal_policy() {
        let (mut app, jid, buf_idx) = silent_room_archive("lab@conf.test");
        app.mam_prefs = Some(policy(ArchiveDefault::Never));

        empty_fin(&mut app, jid);

        let lines = tape(&app, buf_idx);
        assert!(
            lines.contains("Архив загружен"),
            "комнатный буфер обязан вообще получить итог выгрузки: {lines:?}"
        );
        assert!(
            !lines.contains("не архивируется"),
            "личная политика не решает за комнатный архив: {lines:?}"
        );
    }

    #[test]
    fn t_the_prefs_event_caches_the_policy() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        assert!(app.mam_prefs.is_none(), "до ответа сервера политики нет");

        app.handle_xmpp_event(XmppEvent::MamPrefs { prefs: policy(ArchiveDefault::Never) });

        assert_eq!(
            app.mam_prefs.map(|p| p.default),
            Some(ArchiveDefault::Never),
            "ответ сервера обязан дожить до следующей выгрузки"
        );
    }



    // ── Периметр честного обхода (обзор после da6609f) ────────────────────

    #[test]
    fn t_fill_gaps_over_a_year_hole_stays_bounded() {
        // Дыра в 400 дней при суточном шаге — это 400 сегментов, то есть
        // 400 последовательных запросов на одну активацию. Обход обязан
        // расширить шаг, но не число запросов: потолок сегментов один.
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let oldest = now - 400 * 86_400;
        let res = eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        });
        assert_eq!(res.commands.len(), 1, "первый сегмент уходит сразу");
        let mut queries = 1usize;
        loop {
            let r = eng.on_finished(&jid, true, None, None, 0);
            if r.commands.is_empty() {
                break;
            }
            queries += r.commands.len();
            assert!(queries < 1000, "обход обязан заканчиваться, {queries}");
        }
        assert!(
            queries <= 31,
            "годовая дыра не вправе разориться на {queries} запросов"
        );
    }

    #[test]
    fn t_expand_over_a_year_window_stays_bounded() {
        // Тот же потолок обязан держать и expand (скролл через локальную
        // дыру между страницами SQLite): окно в год — не год запросов.
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        // По соглашению вызывающих: `newest` — нижняя граница окна,
        // `oldest` — верхняя (обход идёт снизу вверх).
        let res = eng.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: now - 400 * 86_400,
            oldest: now,
            groupchat: false,
        });
        assert_eq!(res.commands.len(), 1);
        let mut queries = 1usize;
        loop {
            let r = eng.on_finished(&jid, true, None, None, 0);
            if r.commands.is_empty() {
                break;
            }
            queries += r.commands.len();
            assert!(queries < 1000, "expand обязан заканчиваться, {queries}");
        }
        assert!(
            queries <= 31,
            "годовое expand-окно не вправе разориться на {queries} запросов"
        );
    }

    #[test]
    fn t_room_mam_page_proves_its_interval_to_the_registry() {
        // Строки комнатной MAM-страницы — тоже строки архива: по ним
        // реестр обязан узнать, что интервал над самой свежей строкой
        // пуст. Без этого комнату переспрашивают заново.
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let room: Jid = "room@conference.test".parse().unwrap();
        let res = app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: room.clone(),
            until: None,
            groupchat: true,
        });
        assert!(!res.commands.is_empty());
        drain_commands(&mut cmd_rx);
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp() - 7200;
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conference.test".into(),
            nick: "alice".into(),
            body: "archived line".into(),
            stamp: Some(stamp),
        });
        sim_mam_finished(&mut app, &room, true, None);
        assert!(
            app.mam_engine
                .is_covered("room@conference.test", stamp, stamp + 3600),
            "комнатная страница обязана доказать пустоту над своей строкой"
        );
    }

    #[test]
    fn t_range_page_with_only_first_continues_backwards() {
        // Сервер вольнее в времени, чем в форме: на range-запрос без RSM он
        // вправе ответить страницей «сверху» и выдать только <first/>. Остаток
        // сегмента лежит ниже самого старого id страницы — продолжение обязано
        // идти backward-страницами внутри того же time-range, а не хоронить
        // сессию на «нет курсора» (так умирал обход дыры в симуляции T6).
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 5,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let r = eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest: now - 3 * 86_400,
            now,
            groupchat: false,
        });
        assert_eq!(r.commands.len(), 1, "первый сегмент уходит сразу");
        // Первая страница сегмента: верх диапазона, неполная, курсор — только
        // <first/> (сервер не обязан дублировать его как <after/>).
        let r = eng.on_finished(&jid, false, None, Some("s009".into()), 5);
        assert_eq!(r.commands.len(), 1, "first-only страница не вправе ронять сегмент");
        match r.commands.first() {
            Some(XmppCommand::RequestMam {
                start,
                end,
                rsm_before,
                rsm_after,
                ..
            }) => {
                assert_eq!(rsm_before.as_deref(), Some("s009"), "продолжение по <first>");
                assert_eq!(*rsm_after, None, "forward-курсор нам никто не выдавал");
                assert_eq!(*start, Some(now - 86_400), "продолжение остаётся в сегменте");
                assert_eq!(*end, Some(now), "продолжение остаётся в сегменте");
            }
            other => panic!("ожидался RequestMam, а пришло {other:?}"),
        }
        // Вторая first-only страница: курсор сменился — идём дальше.
        let r = eng.on_finished(&jid, false, None, Some("s004".into()), 10);
        assert_eq!(r.commands.len(), 1, "вторая страница тоже продолжена");
        // Сегмент исчерпан — обход переходит к следующему.
        let r = eng.on_finished(&jid, true, None, None, 12);
        assert_eq!(r.commands.len(), 1, "после сегмента — следующий");
    }

    /// Первая страница сегмента обязана спрашиваться с пустым `<before/>`.
    ///
    /// Range-запрос без RSM — не «нейтральный» запрос, а запрос с неизвестным
    /// началом: Prosody на него выдаёт страницу с САМОГО ДРЕВНЕГО конца окна
    /// (замер 26-12-2026 на комнате с архивом 2019→2026: окно в 263 станза
    /// вернуло 50 древнейших, `<first/>` = древнейший id страницы), а остаток
    /// лежит ВЫШЕ. Продолжить такой ход курсором `<before>` по `<first/>` —
    /// значит шагнуть за `start` окна: сервер отвечает пустотой с
    /// `complete='true'`, автомат считает сегмент дочитанным, а 213 станз
    /// окна остаются неотданными навечно. Пустой `<before/>` (XEP-0059 §2.5,
    /// «последняя страница до `end`») тот же замер закрывает полностью: 263
    /// станза семью страницами backward, без дублей и с честным `complete`.
    #[test]
    fn t_первая_страница_сегмента_идёт_backward_с_пустым_before() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 5,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let r = eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest: now - 3 * 86_400,
            now,
            groupchat: false,
        });
        match r.commands.first() {
            Some(XmppCommand::RequestMam {
                max,
                start,
                end,
                rsm_before,
                rsm_after,
                ..
            }) => {
                assert_eq!(
                    rsm_before.as_deref(),
                    Some(""),
                    "первая страница сегмента — backward: пустой <before/> (= последняя страница до `end`)"
                );
                assert_eq!(*rsm_after, None, "ход один — backward, forward-курсор не нужен");
                assert_eq!(*max, 5, "страница того же размера, что и остальной обход");
                assert_eq!(*start, Some(now - 86_400), "окно сегмента осталось на месте");
                assert_eq!(*end, Some(now), "окно сегмента осталось на месте");
            }
            other => panic!("ожидался RequestMam, а пришло {other:?}"),
        }
    }

    /// Пустое продолжение неполной страницы не подтверждает дыру.
    ///
    /// Страница сегмента принесла строки и сказала `incomplete`; продолжение
    /// вернулось ПУСТЫМ, но сразу с `complete='true'`. По прежней политике
    /// движок смотрел только на последнюю страницу: пустая + пройденная = дыра
    /// на весь сегмент. В зелёном прогоне П.21 так родились девять ложных меток
    /// на 95-суточные окна, из которых успели взять по 50 станзов (замер живьём:
    /// в подобное окно влезало 263) — и метка запрещала переспрашивать интервал
    /// до самого `--force`.
    #[test]
    fn t_пустое_продолжение_не_объявляет_сегмент_пустым() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            // Шаг заведомо больше окна — сегмент ровно один, границы предсказуемы.
            gap_fill_step_days: 3650,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let oldest = now - 10 * 86_400;
        eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        });

        // Страница 1: данные есть, сервер обещает продолжение.
        let ts = now - 5 * 86_400;
        eng.note_message_arrived("bob@test", Some(ts));
        let r = eng.on_finished(&jid, false, None, Some("s009".into()), 1);
        assert_eq!(r.commands.len(), 1, "неполная страница обязана быть продолжена");

        // Страница 2: пусто и «полно» — продолжение упёрлось в мёртвый курсор.
        let out = eng.on_finished(&jid, true, None, None, 1);
        assert!(
            !out
                .events
                .iter()
                .any(|e| matches!(e, MamEvent::GapConfirmed { .. })),
            "сегмент уже принёс строки — объявлять его пустым нельзя: {out:?}"
        );
        assert!(
            !eng.is_gap_marked("bob@test", oldest + 1, now),
            "ложная метка запрещала бы переспрашивать живой интервал до самого --force"
        );
    }

    // ---- П.4: метка подтверждённой пустоты --------------------------------

    /// Движок обязан различать «сервер ответил пусто» и «мы не доспросили»:
    /// метку ставит только первое — и только на пройденный сегмент.
    #[test]
    fn t_пустой_пройденный_сегмент_подтверждает_дыру() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            // Шаг заведомо больше окна — сегмент ровно один, границы предсказуемы.
            gap_fill_step_days: 3650,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let oldest = now - 10 * 86_400;
        let res = eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        });
        assert_eq!(res.commands.len(), 1, "сегмент уходит одним запросом");

        let out = eng.on_finished(&jid, true, None, None, 0);
        let gaps: Vec<(i64, i64)> = out
            .events
            .iter()
            .filter_map(|e| match e {
                MamEvent::GapConfirmed { from, to, .. } => Some((*from, *to)),
                _ => None,
            })
            .collect();
        assert_eq!(gaps.len(), 1, "пустой сегмент — ровно одна метка: {out:?}");
        let (from, to) = gaps[0];
        assert!(
            from >= oldest && to <= now && to > from,
            "метка обязана лежать в запрошенном окне: {from}→{to}"
        );
        assert!(
            eng.is_covered("bob@test", from, to),
            "тот же интервал попадает в реестр покрытия"
        );
    }

    /// На странице есть строки — пустоты нет, есть данные. Метка тут ни при
    /// чём: иначе подтверждённой дырой объявлялся бы любой успешный ответ.
    #[test]
    fn t_страница_с_данными_дыру_не_отмечает() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 3650,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest: now - 10 * 86_400,
            now,
            groupchat: false,
        });
        eng.note_message_arrived("bob@test", Some(now - 5 * 86_400));
        let out = eng.on_finished(&jid, true, None, None, 1);
        assert!(
            !out
                .events
                .iter()
                .any(|e| matches!(e, MamEvent::GapConfirmed { .. })),
            "на странице есть строки — отмечать нечего: {out:?}"
        );
    }

    /// Сегмент, откуда пришли данные, переспрашивается: страница могла упереться
    /// в `max` и оставить строки неотданными. Неотпрашивается только
    /// подтверждённая пустота — иначе одна успешная страница закрывала бы весь
    /// интервал для `/mam fillgaps`.
    #[test]
    fn t_сегмент_с_данными_переспрашивается() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 3650,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let oldest = now - 10 * 86_400;
        let cmd = || MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        };

        eng.handle_command(cmd());
        eng.note_message_arrived("bob@test", Some(now - 5 * 86_400));
        eng.on_finished(&jid, true, None, None, 1);
        let again = eng.handle_command(cmd());
        assert_eq!(
            again.commands.len(),
            1,
            "данные — не дыра, сегмент снова в работе: {again:?}"
        );

        // А здесь сервер сказал «пусто» — тот же вызов обязан промолчать и
        // объяснить человеку, почему.
        eng.on_finished(&jid, true, None, None, 0);
        let third = eng.handle_command(cmd());
        assert!(
            third.commands.is_empty(),
            "подтверждённую пустоту не переспрашиваем: {third:?}"
        );
        assert!(
            third.events.iter().any(|e| matches!(
                e,
                MamEvent::Complete { message, .. } if message.contains("подтверждал пустоту")
            )),
            "молчание надо объяснить: {third:?}"
        );
    }

    /// Обрыв соединения — молчание, а не ответ. Сервер ничего не сказал про
    /// содержимое, и интервал обязан остаться переспрашиваемым.
    #[test]
    fn t_ошибка_транспорта_метку_не_ставит() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 3650,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let oldest = now - 10 * 86_400;
        eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        });
        let out = eng.fail_session(&jid, "connection closed");
        assert!(
            !out.events
                .iter()
                .any(|e| matches!(e, MamEvent::GapConfirmed { .. })),
            "метку ставит подтверждение сервера, не обрыв: {out:?}"
        );
        assert!(
            !eng.is_covered("bob@test", oldest, now),
            "сорванный сегмент не считается пройденным"
        );
    }

    /// «Дай последние N» не имеет нижней границы: пустой ответ на него — это
    /// «новых нет», а не «архив пуст от начала времён».
    #[test]
    fn t_пустой_ответ_на_последнюю_страницу_пустоту_не_объявляет() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        let jid: Jid = "bob@test".parse().unwrap();
        eng.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        let out = eng.on_finished(&jid, true, None, None, 0);
        assert!(
            !out.events
                .iter()
                .any(|e| matches!(e, MamEvent::GapConfirmed { .. })),
            "у Latest нижней границы нет — отмечать нечего: {out:?}"
        );
    }

    /// Реестр покрытия заменяется, а не дополняется: после `--force` в памяти
    /// не должно оставаться интервалов, которые человек только что снял в базе.
    #[test]
    fn t_после_force_реестр_переписывается_целиком() {
        let mut eng = crate::mam::MamEngine::new(crate::mam::MamConfig {
            page_size: 50,
            gap_fill_days: 7,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        });
        eng.set_coverage("bob@test", vec![(100, 200), (300, 400)]);
        assert!(eng.is_covered("bob@test", 150, 190));
        assert!(eng.is_covered("bob@test", 350, 390));

        eng.set_coverage("bob@test", vec![(300, 400)]);
        assert!(
            !eng.is_covered("bob@test", 150, 190),
            "снятый интервал обязан переспрашиваться"
        );
        assert!(eng.is_covered("bob@test", 350, 390));
    }
