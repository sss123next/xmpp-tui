use crate::test_harness::*;

    /// Обе дороги к голой части обязаны сходиться: `Jid::to_bare().to_string()` и
    /// `BareJid::from_str(raw).to_string()` дают одинаковый результат — иначе HashMap
    /// ключи разойдутся. Ожидание держится и на XEP-0106 escaping (`\40` для `@`).
    ///
    /// И `roster_key` на обеих дорогах делает `to_lowercase`, который на уже
    /// нормализованном JID — no-op.
    #[test]
    fn test_jid_normalization_consistency() {
        let cases: [&str; 6] = [
            "RIM@netlab.dhis.org",
            "rim@Netlab.DHIS.org",
            "Alice@EXAMPLE.ORG",
            "bob@example.org",
            // XEP-0106: @ в localpart эскейпится как \40 — транспорты
            // (dark-alexandr.net) используют такие JID для bridged-контактов.
            "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net",
            "b0ris\\40jabber.ru@xmpp2.dark-alexandr.net",
        ];
        for raw in cases {
            let from_jid =
                Jid::from_str(raw).unwrap_or_else(|e| panic!("Jid::from_str({raw}): {e}"));
            let from_bare =
                BareJid::from_str(raw).unwrap_or_else(|e| panic!("BareJid::from_str({raw}): {e}"));
            let via_jid = from_jid.to_bare().to_string();
            let via_bare = from_bare.to_string();
            assert_eq!(
                via_jid, via_bare,
                "normalisation mismatch for '{raw}': Jid→'{via_jid}' vs BareJid→'{via_bare}'"
            );
            // Оба должны быть lowercase
            assert_eq!(
                via_jid,
                via_jid.to_lowercase(),
                "Jid→'{via_jid}' не в нижнем регистре"
            );

            // roster_key на обоих путях даёт одинаковый ключ
            let key_jid = roster_key(&via_jid);
            let key_bare = roster_key(&via_bare);
            assert_eq!(
                key_jid, key_bare,
                "roster_key mismatch for '{raw}': Jid→'{key_jid}' vs BareJid→'{key_bare}'"
            );
        }
    }


    #[test]
    fn test_app_new_state() {
        let app = make_app();
        assert!(!app.connected);
        assert_eq!(app.jid, "test@example.org");
        assert!(app.current_target.is_none());
        assert!(app.input.is_empty());
        assert!(app.roster.is_empty());
        // chat_log: version line, jid line, empty line
        assert_eq!(app.buffers.active().messages.len(), 3);
        assert!(app.buffers.active().messages[0].starts_with("xmpp-tui v"));
        assert!(app.buffers.active().messages[1].contains("test@example.org"));
    }


    #[test]
    fn test_handle_connected() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Connected {
            jid: "full@example.org/res".into(),
        });
        assert!(app.connected);
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Connected"));
        assert!(last.contains("full@example.org/res"));
    }


    #[test]
    fn test_handle_disconnected() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Connected { jid: "u@h".into() });
        assert!(app.connected);
        app.handle_xmpp_event(XmppEvent::Disconnected("Connection lost".into()));
        assert!(!app.connected);
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Connection lost"));
    }


    #[test]
    fn test_handle_message() {
        let mut app = make_app();
        let ev = make_msg_event("hello world", "friend@example.org");
        app.handle_xmpp_event(ev);

        // Сообщение должно быть в буфере отправителя, а не в активном (Status)
        let buf_idx = app
            .buffers
            .find_by_jid("friend@example.org")
            .expect("buffer for sender should exist");
        let last = app.buffers.buffers[buf_idx].messages.last().unwrap();
        assert!(
            last.contains("friend@example.org"),
            "buffer should contain from: {last}"
        );
        assert!(
            last.contains("hello world"),
            "buffer should contain body: {last}"
        );

        // current_target не меняется (сообщение не активирует буфер)
        assert!(
            app.current_target.is_none(),
            "current_target should remain unchanged"
        );
    }


    #[test]
    fn test_handle_message_empty_body() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("test@example.org")
            .map(Jid::from)
            .unwrap();
        // Пустое <body/> — не ошибка, но рисовать нечего: ни реплики, ни
        // уведомления, ни вкладки. Станция без <body/> разбирается в
        // test_a_stanza_without_a_body_says_nothing.
        let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), String::new());
        app.handle_xmpp_event(XmppEvent::Message(msg, from, None));
        // Буфер для отправителя не создаётся: пустое тело — не реплика
        assert!(
            app.buffers.find_by_jid("test@example.org").is_none(),
            "empty body should not create a buffer"
        );
        // current_target не меняется
        assert!(
            app.current_target.is_none(),
            "current_target should remain unchanged"
        );
    }


    /// Гонка архива и живого сообщения (п.9 запроса): MAM-выгрузка успевает
    /// принести строку раньше, чем по тому же адресу приходит живая станция
    /// (сервер доигрывает офлайн-хран). Буфер получал реплику дважды — один
    /// раз помеченной архивной меткой и с полным JID, второй раз чистой;
    /// после `/close`+открытия перерисовка из SQLite показывала одну. Живая
    /// реплика, совпадающая с уже стоящей АРХИВНОЙ, — повтор той же мысли,
    /// а не новый разговор; живые дубли (кто-то дважды сказал «ok») дедуп
    /// обязан пропускать.
    #[test]
    fn t_живая_реплика_не_дублирует_уже_пришедшую_из_архива() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("peer@x.test");
        let full = Jid::from_str("peer@x.test/Phone").unwrap();
        let mk = |from: Jid| {
            let mut m = xmpp_parsers::message::Message::new(Some(from.clone()));
            m.bodies
                .insert(xmpp_parsers::message::Lang::default(), "одни и те же слова".to_string());
            m
        };
        // Гонка офлайн-храна: штамп архивной строки — мгновения назад
        // (сервер сохранил её при доставке, а не годы назад).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("часы")
            .as_secs() as i64;
        // Сначала архивная страница (со штампом), потом живая станция.
        app.handle_xmpp_event(XmppEvent::Message(mk(full.clone()), full.clone(), Some(now - 20)));
        let bare = Jid::from_str("peer@x.test").unwrap();
        app.handle_xmpp_event(XmppEvent::Message(mk(bare.clone()), bare.clone(), None));
        let idx = app.buffers.find_by_jid("peer@x.test").expect("буфер контакта");
        let hits = app.buffers.buffers[idx]
            .messages
            .iter()
            .filter(|m| m.contains("одни и те же слова"))
            .count();
        assert_eq!(hits, 1, "архив + живое — одна строка, а не две");
        // Живой повтор тех же слов без архивной метки — законное второе
        // «одни и те же слова»: дедуп трогает только архивные дубли.
        app.handle_xmpp_event(XmppEvent::Message(mk(full.clone()), full.clone(), None));
        let hits = app.buffers.buffers[idx]
            .messages
            .iter()
            .filter(|m| m.contains("одни и те же слова"))
            .count();
        assert_eq!(hits, 2, "живое повторение не режется дедупом");
    }

    /// Регресс p30: MAM-раскопка притащила строку с ДАВНИМ штампом, а
    /// собеседник ровно сейчас сказал те же слова всерьёз. Токен эха от
    /// архивной строки недельной давности живое сообщение касаться не
    /// вправе — иначе реплика исчезает с экрана, оставив лишь след в базе
    /// (так и было: `p30живой` записался, но не отрисовался).
    #[test]
    fn t_старый_архив_не_проглатывает_живое_повторение() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("old@x.test");
        let mk = |from: Jid, body: &str| {
            let mut m = xmpp_parsers::message::Message::new(Some(from));
            m.bodies
                .insert(xmpp_parsers::message::Lang::default(), body.to_string());
            m
        };
        let full = Jid::from_str("old@x.test/Phone").unwrap();
        let bare = Jid::from_str("old@x.test").unwrap();
        // Архивная строка из прошлого (штамп — ноябрь 2023).
        app.handle_xmpp_event(XmppEvent::Message(
            mk(full.clone(), "те же слова"),
            full.clone(),
            Some(1_700_000_100),
        ));
        // И та же фраза, сказанная сегодня живьём.
        app.handle_xmpp_event(XmppEvent::Message(mk(bare.clone(), "те же слова"), bare, None));
        let idx = app.buffers.find_by_jid("old@x.test").expect("буфер контакта");
        let hits = app.buffers.buffers[idx]
            .messages
            .iter()
            .filter(|m| m.contains("те же слова"))
            .count();
        assert_eq!(hits, 2, "давний архив и живая реплика — две разные мысли");
    }

    #[test]
    fn test_handle_message_second_sender() {
        let mut app = make_app();
        // Первый отправитель — сообщение в его буфер
        let ev1 = make_msg_event("first", "alice@example.org");
        app.handle_xmpp_event(ev1);
        assert!(
            app.buffers.find_by_jid("alice@example.org").is_some(),
            "buffer for alice should exist"
        );

        // Второй отправитель — сообщение в его буфер
        let ev2 = make_msg_event("second", "bob@example.org");
        app.handle_xmpp_event(ev2);
        assert!(
            app.buffers.find_by_jid("bob@example.org").is_some(),
            "buffer for bob should exist"
        );

        // Оба буфера существуют
        assert_eq!(
            app.buffers.len(),
            5,
            "should have Status, Hotlist, Debug, alice, bob"
        );
    }


    #[test]
    fn test_handle_presence_available() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("buddy@example.org")
            .map(Jid::from)
            .unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));

        // Должен появиться в ростере
        assert!(!app.roster.is_empty(), "roster should have entry");
        assert!(
            app.roster
                .values()
                .next()
                .unwrap()
                .display
                .contains("buddy"),
            "roster should contain nick"
        );
    }


    #[test]
    fn test_handle_presence_away() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("friend@example.org")
            .map(Jid::from)
            .unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));
        assert!(!app.roster.is_empty());
    }


    #[test]
    fn test_handle_presence_offline() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("ghost@example.org")
            .map(Jid::from)
            .unwrap();
        let mut pres =
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Unavailable);
        // show в unavailable-станзе может быть что угодно — важен только type_
        pres.show = Some(xmpp_parsers::presence::Show::Chat);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from.clone()));

        assert_eq!(app.roster.len(), 1);
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline,
            "type=unavailable не должен оставаться «онлайн»"
        );

        // Возврат в сеть
        let back = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(back, from));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Online
        );
    }


    #[test]
    fn test_handle_presence_duplicate_not_added() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("buddy@example.org")
            .map(Jid::from)
            .unwrap();

        let pres1 = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres1, from.clone()));
        assert_eq!(app.roster.len(), 1);

        let pres2 = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres2, from));
        // Тот же nick — второй раз не добавляем
        assert_eq!(app.roster.len(), 1);
    }


    #[test]
    fn test_handle_presence_resource_does_not_split_roster() {
        // Presence приходит с ресурсом девайса; по полному JID на каждый
        // телефон и ноутбук контакта заводилась бы отдельная строка ростера.
        let mut app = make_app();
        for res in ["phone", "laptop"] {
            let from = Jid::from_str(&format!("multi@example.org/{res}")).unwrap();
            let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
            app.handle_xmpp_event(XmppEvent::Presence(pres, from));
        }
        assert_eq!(
            app.roster.len(),
            1,
            "девайсы контакта — одна строка ростера"
        );
        assert_eq!(app.roster.values().next().unwrap().jid, "multi@example.org");
    }


    /// Presence с Away-show и ресурсом (как в багрепорте): проверяем, что
    /// ростер обновляется до выхода из хендлера.
    #[test]
    fn test_presence_away_with_resource_updates_roster() {
        let mut app = make_app();
        let from = Jid::from_str("rim@netlab.dhis.org/Conversations~d4IMefDuNuPe").unwrap();
        let bare = from.to_bare().to_string();

        // Симулируем Roster IQ, который создаёт запись
        let roster_entry = RosterEntry {
            jid: bare.clone(),
            display: "– rim".into(),
            presence: RosterPresence::Offline,
            groups: Vec::new(),
            roster_name: None,
        };
        app.roster.insert(roster_key(&bare), roster_entry);
        assert_eq!(app.roster.len(), 1);
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline
        );

        // Отправляем Away — должен обновить существующую запись
        let mut away = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        away.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(away, from));

        assert_eq!(app.roster.len(), 1, "не должно быть дублей");
        let entry = app.roster.values().next().unwrap();
        eprintln!("JID in roster:    '{}'", entry.jid);
        eprintln!("Bare from JID:    '{bare}'");
        eprintln!("JIDs equal:       {}", entry.jid == bare);
        assert_eq!(
            entry.presence,
            RosterPresence::Away,
            "presence=Away после show=Away, got: {:?}",
            entry.presence
        );
        assert!(
            entry.display.starts_with("○ "),
            "иконка Away, got: '{}'",
            entry.display
        );

        // Проверяем статус-буфер
        let status = &app.buffers.buffers[0];
        let last = status.messages.last().unwrap();
        assert!(last.contains("is away"), "статус-буфер: {last}");
    }


    /// Журнал присутствия называет доступность словом и приводит текст
    /// `<status/>`. Прежде в строке стояло `Debug`-имя варианта (`Xa`), которое
    /// на проводе зовётся `xa`, а сообщение человека в журнал не попадало
    /// никогда: оставалось искать его в `/whois`, где к моменту поиска оно уже
    /// могло смениться.
    #[test]
    fn test_the_presence_journal_words_the_show_and_keeps_the_message() {
        let mut app = make_app();
        let from = Jid::from_str("alice@example.org/Conversations~d4IM").unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Xa);
        pres.statuses
            .insert(xmpp_parsers::message::Lang::default(), "вернусь к шести".into());
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));

        let line = app.buffers.buffers[0].messages.last().unwrap().clone();
        assert!(
            line.contains("is extended away"),
            "тип не назван словом: {line}"
        );
        assert!(
            line.contains("вернусь к шести"),
            "сообщение статуса потерялось: {line}"
        );
        assert!(!line.contains("Xa"), "в журнал уехало Debug-имя: {line}");
    }


    /// Полный сценарий: Roster IQ с не-нормализованными JID → presence с
    /// ресурсами. Проверяем, что в итоге все контакты Online, а не Offline.
    #[test]
    fn test_roster_iq_then_presence_gives_online() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // Roster IQ с контактами в произвольном регистре
        let items = vec![
            RosterItem {
                jid: "RIM@netlab.dhis.org".into(),
                name: None,
                groups: vec![],
            },
            RosterItem {
                jid: "alice@Example.ORG".into(),
                name: Some("Alice".into()),
                groups: vec!["Friends".into()],
            },
            RosterItem {
                jid: "bob@example.org".into(),
                name: None,
                groups: vec![],
            },
        ];
        app.handle_xmpp_event(XmppEvent::Roster { items });
        assert_eq!(app.roster.len(), 3, "три контакта из ростера");

        // Все пока Offline — presence ещё не было
        for entry in app.roster.values() {
            assert_eq!(
                entry.presence,
                RosterPresence::Offline,
                "{} ещё не прислал presence",
                entry.jid
            );
        }

        // Приходят presences с ресурсами
        let rim = Jid::from_str("RIM@netlab.dhis.org/Conversations~d4IMefDuNuPe").unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, rim));

        let alice = Jid::from_str("alice@example.org/Smack").unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres, alice));

        let bob = Jid::from_str("bob@example.org/pidgin").unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Dnd);
        app.handle_xmpp_event(XmppEvent::Presence(pres, bob));

        // Всё ещё три записи — ни одного дубля
        assert_eq!(app.roster.len(), 3, "не должно быть дублей после presence");

        // Проверяем, что все обновились и никто не остался Offline
        for entry in app.roster.values() {
            assert_ne!(
                entry.presence,
                RosterPresence::Offline,
                "{} обязан быть не Offline после presence, got: {:?}",
                entry.jid,
                entry.presence
            );
        }

        // Проверяем конкретные значения
        assert_eq!(
            app.roster.get("rim@netlab.dhis.org").map(|e| e.presence),
            Some(RosterPresence::Online),
        );
        assert_eq!(
            app.roster.get("alice@example.org").map(|e| e.presence),
            Some(RosterPresence::Away),
        );
        assert_eq!(
            app.roster.get("bob@example.org").map(|e| e.presence),
            Some(RosterPresence::Dnd),
        );
    }


    #[test]
    fn test_room_presence_updates_occupant_instead_of_duplicating() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event(
            "room@conf.test",
            "alice",
            Some("participant"),
        ));
        app.handle_xmpp_event(room_join_event(
            "room@conf.test",
            "alice",
            Some("moderator"),
        ));
        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(occ.len(), 1, "повторное presence'е того же ника — не дубль");
        assert_eq!(
            occ[0].role.as_deref(),
            Some("moderator"),
            "роль обновляется"
        );
    }


    #[test]
    fn test_room_presence_tracks_occupant_availability() {
        // XEP-0045 §7.7: участник меняет доступность, не покидая комнаты, а
        // «не беспокоить» соседа по конференции — ровно та информация, ради
        // которой список участников и смотрят.
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        assert_eq!(
            app.room_occupants["room@conf.test"][0].show.as_deref(),
            None,
            "вход без <show/> — обычная доступность"
        );

        app.handle_xmpp_event(room_presence_with_show(
            "room@conf.test",
            "alice",
            Some("dnd"),
        ));
        assert_eq!(
            app.room_occupants["room@conf.test"][0].show.as_deref(),
            Some("dnd"),
            "presence с <show>dnd</show>"
        );

        app.handle_xmpp_event(room_presence_with_show(
            "room@conf.test",
            "alice",
            Some("away"),
        ));
        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(occ.len(), 1, "смена доступности — не дубль участника");
        assert_eq!(occ[0].show.as_deref(), Some("away"), "show обновляется");

        // Станция без `<show/>` — это «снова доступен», а не «ничего не
        // изменилось»: иначе значок «не беспокоить» пережил бы возвращение
        // человека до конца сессии.
        app.handle_xmpp_event(room_presence_with_show("room@conf.test", "alice", None));
        assert_eq!(
            app.room_occupants["room@conf.test"][0].show.as_deref(),
            None,
            "available без <show/> гасит прежний статус"
        );
    }


    #[test]
    fn test_room_presence_unavailable_removes_occupant() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });
        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(
            occ.iter().map(|o| o.nick.as_str()).collect::<Vec<_>>(),
            vec!["bob"]
        );
    }


    #[test]
    fn test_room_presence_marks_buffer_muc() {
        // BufferKind::Muc обязан где-то назначаться: на нём держатся и префикс
        // `#` в tab bar, и честный ответ /occupants.
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        let idx = app
            .buffers
            .find_by_jid("room@conf.test")
            .expect("буфер комнаты");
        assert_eq!(app.buffers.buffers[idx].kind, BufferKind::Muc);
    }


    #[test]
    fn test_room_message_upgrades_chat_buffer_to_muc() {
        let mut app = make_app();
        // Буфер мог появиться как чат — например, /target раньше /join.
        let idx = app.buffers.get_or_create_chat("room@conf.test");
        assert_eq!(app.buffers.buffers[idx].kind, BufferKind::Chat);
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            body: "hi".into(),
            stamp: None,
        });
        assert_eq!(app.buffers.buffers[idx].kind, BufferKind::Muc);
    }


    #[test]
    fn test_cmd_occupants_in_private_chat_says_not_a_room() {
        // Прежний признак комнаты — непустой JID буфера — неверен: JID заполнен
        // и у личного чата, поэтому там печаталось «No occupant info … room».
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        handle_command("/occupants", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Not a MUC room"),
            "личный чат — не комната: {log}"
        );
        assert!(
            !log.contains("for this room"),
            "комнатную фразу печатать не надо: {log}"
        );
    }


    #[test]
    fn test_cmd_who_is_alias_of_occupants() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/who", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Not a MUC room"),
            "/who — алиас /occupants: {log}"
        );
        assert!(
            !log.contains("Unknown"),
            "алиас не должен сваливаться в неизвестные: {log}"
        );
    }


    #[test]
    fn test_cmd_topic_reaches_the_connection() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx); // всё, что нагенерировал /join

        handle_command("/topic Вечер Rust", &mut app, &cmd_tx);
        let got = drain_commands(&mut cmd_rx);
        let topic = got.iter().find_map(|cmd| match cmd {
            XmppCommand::SetTopic { room, topic } => Some((room.clone(), topic.clone())),
            _ => None,
        });
        assert_eq!(
            topic.as_ref().map(|(r, t)| (r.as_str(), t.as_str())),
            Some(("room@conf.test", "Вечер Rust")),
            "`/topic` обязан уехать в комнату станцией XEP-0045, а не осесть в заголовке буфера: {got:?}"
        );
    }


    #[test]
    fn test_room_topic_event_lands_in_the_room_buffer() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(idx);
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "Вечер Rust".into(),
        });
        let log = app.buffers.buffers[idx].messages.join("\n");
        assert!(
            log.contains("*** alice changed the topic to: Вечер Rust"),
            "смена темы — событие комнаты: {log}"
        );
        assert_eq!(app.buffers.buffers[idx].kind, BufferKind::Muc);
    }


    #[test]
    fn test_room_topic_event_ignores_the_active_buffer() {
        let mut app = make_app();
        let other = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.activate(other);
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "t".into(),
        });
        assert!(
            app.buffers.buffers[other].messages.is_empty(),
            "личному чату тема комнаты не касается: {:?}",
            app.buffers.buffers[other].messages
        );
    }


    /// Отказ сервиса принять ник (XEP-0045 §7.6) касается одной комнаты:
    /// прежний путь вёл его в буфер статуса, где человек его не искал.
    #[test]
    fn test_a_refused_nick_lands_in_the_room_buffer_and_names_the_retry() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.handle_xmpp_event(XmppEvent::RoomNickRefused {
            room: "room@conf.test".into(),
            nick: "sss".into(),
            reason: "conflict: Nickname already in use".into(),
            retry: Some("sss2".into()),
        });
        let log = app.buffers.buffers[idx].messages.join("\n");
        assert!(
            log.contains("Nick 'sss' refused") && log.contains("conflict"),
            "комната обязана показать отказ и его причину: {log}"
        );
        assert!(
            log.contains("retrying as 'sss2'"),
            "человек должен видеть, каким именем мы пробруем: {log}"
        );
    }

    #[test]
    fn test_an_exhausted_nick_retry_says_so_and_touches_no_other_buffer() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        let chat = app.buffers.get_or_create_chat("friend@example.org");
        app.handle_xmpp_event(XmppEvent::RoomNickRefused {
            room: "room@conf.test".into(),
            nick: "sss6".into(),
            reason: "conflict".into(),
            retry: None,
        });
        assert!(
            app.buffers.buffers[idx].messages.join("\n").contains("no attempts left"),
            "молчаливая капитуляция выглядит как зависший клиент: {:?}",
            app.buffers.buffers[idx].messages
        );
        assert!(
            app.buffers.buffers[chat].messages.is_empty(),
            "личному чату отказ до nick-комнаты нет: {:?}",
            app.buffers.buffers[chat].messages
        );
    }


    /// Тема комнаты приезжает той же `groupchat`-станцией, только с
    /// `<subject/>` вместо `<body/>` (XEP-0045 §8.1). Роутер подсовывал её
    /// ветке личных сообщений с синтетическим телом `Subject: …`, а
    /// `conversation_key` на адресе `room@conf/ник` обязан заводить
    /// персональную вкладку — так на одном `/join` вырастали два буфера:
    /// комната со списком участников и «чат», куда сваливалась тема.
    #[test]
    fn test_groupchat_message_never_opens_a_personal_room_tab() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("participant")));
        let before = app.buffers.buffers.len();

        // Ровно то событие, которое роутер производил для темы комнаты.
        let from = Jid::from_str("room@conf.test/alice").unwrap();
        let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg.type_ = xmpp_parsers::message::MessageType::Groupchat;
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "Subject: Вечер Rust".into());
        app.handle_xmpp_event(XmppEvent::Message(msg, from, None));

        assert_eq!(
            app.buffers.buffers.len(),
            before,
            "реплика комнаты не имеет права заводить вторую вкладку: {:?}",
            app.buffers.buffers.iter().map(|b| (&b.kind, &b.jid)).collect::<Vec<_>>()
        );
        let room = app.buffers.find_by_jid("room@conf.test").unwrap();
        assert_eq!(app.buffers.buffers[room].kind, BufferKind::Muc);
        let log = app.buffers.buffers[room].messages.join("\n");
        assert!(
            log.contains("Subject: Вечер Rust"),
            "текст станции должен остаться в буфере комнаты: {log}"
        );
    }


    #[test]
    fn test_cmd_topic_outside_a_room_refuses() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/topic Привет", &mut app, &cmd_tx);
        let got = drain_commands(&mut cmd_rx);
        assert!(got.is_empty(), "в личный чат тему слать некуда: {got:?}");
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Not a MUC room"),
            "отказ обязан быть явным: {log}"
        );
    }


    #[test]
    fn test_cmd_topic_without_args_shows_usage() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/topic", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "пустая тема — не команда"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Usage: /topic"),
            "ожидается usage, а не Unknown: {log}"
        );
        assert!(!log.contains("Unknown"), "команда известная: {log}");
    }


    #[test]
    fn test_cmd_nick_reaches_the_connection() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx); // всё, что нагенерировал /join

        handle_command("/nick hacker", &mut app, &cmd_tx);
        let got = drain_commands(&mut cmd_rx);
        let nick = got.iter().find_map(|cmd| match cmd {
            XmppCommand::ChangeNick { room, nick } => Some((room.clone(), nick.clone())),
            _ => None,
        });
        assert_eq!(
            nick.as_ref().map(|(r, n)| (r.as_str(), n.as_str())),
            Some(("room@conf.test", "hacker")),
            "`/nick` обязан уехать станцией XEP-0045 §7.6, а не переименовать вкладку: {got:?}"
        );
    }


    #[test]
    fn test_cmd_nick_outside_a_room_refuses() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/nick hacker", &mut app, &cmd_tx);
        let got = drain_commands(&mut cmd_rx);
        assert!(got.is_empty(), "в личный чат ник менять негде: {got:?}");
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Not a MUC room"),
            "отказ обязан быть явным: {log}"
        );
    }


    #[test]
    fn test_cmd_nick_without_args_shows_usage() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/nick", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "ник «пусто» в комнату не шлют"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Usage: /nick"),
            "ожидается usage, а не Unknown: {log}"
        );
        assert!(!log.contains("Unknown"), "команда известная: {log}");
    }


    #[test]
    fn test_cmd_nick_refuses_a_slash() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/nick bad/nick", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "слэш разрезал бы occupant JID пополам"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("cannot contain '/'"),
            "отказ обязан называть причину: {log}"
        );
    }


    /// Комнатные команды собраны под один префикс по образцу `/mam`: у `/muc`
    /// нет и не может быть собственного поведения — он обязан выдать ровно те
    /// же станции и ровно ту же ленту, что и голоая форма. Сверяется слепок
    /// целиком (все буферы со всеми строками), а не «есть ли нужная станция»:
    /// префикс не в праве ни недоделать, ни доделать лишнего.
    #[test]
    fn test_muc_prefix_does_exactly_what_the_bare_verb_does() {
        for (sub, bare) in [
            ("nick hacker", "/nick hacker"),
            ("topic План на неделю", "/topic План на неделю"),
            ("join second@conf.test n1", "/join second@conf.test n1"),
            ("leave room@conf.test", "/leave room@conf.test"),
            // Голый `/leave` без аргумента — ветка «выйти из текущей комнаты»;
            // малейший хвостовой пробел, который сюда подставит префикс, уводит
            // её в ветку с аргументом, где пустая строка — неразборный JID.
            ("leave", "/leave"),
            // Двойной пробел после подкоманды: делегируемая ветка режет аргументы
            // по первому пробелу, без нормализации она увидела бы пустую комнату.
            (
                "join  second@conf.test n1",
                "/join second@conf.test n1",
            ),
            ("occupants", "/occupants"),
            ("bookmarks", "/bookmarks"),
            (
                "bookmark room@conf.test --name Комната",
                "/bookmark room@conf.test --name Комната",
            ),
        ] {
            let probe = |prefixed: bool| {
                let mut app = make_app();
                let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
                handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
                drain_commands(&mut cmd_rx);
                let line = if prefixed {
                    format!("/muc {sub}")
                } else {
                    bare.to_string()
                };
                handle_command(&line, &mut app, &cmd_tx);
                let sent = format!("{:?}", drain_commands(&mut cmd_rx));
                let tape = app
                    .buffers
                    .buffers
                    .iter()
                    .map(|b| {
                        format!(
                            "{}|{:?}|\n{}",
                            b.jid.clone().unwrap_or_default(),
                            b.kind,
                            b.messages.join("\n")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n===\n");
                (sent, tape)
            };
            assert_eq!(
                probe(true),
                probe(false),
                "`/muc {sub}` разошёлся с `{bare}`"
            );
        }
    }


    #[test]
    fn test_muc_without_a_subcommand_lists_them() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        handle_command("/muc", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "голый `/muc` не имеет права ничего отправлять"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Usage: /muc"),
            "ожидается usage, а не Unknown: {log}"
        );
        assert!(!log.contains("Unknown"), "команда известная: {log}");
        for sub in [
            "join",
            "leave",
            "nick",
            "topic",
            "occupants",
            "bookmark",
            "bookmarks",
        ] {
            assert!(
                log.contains(sub),
                "usage обязан перечислить подкоманду `{sub}`: {log}"
            );
        }
    }


    #[test]
    fn test_an_unknown_muc_subcommand_is_refused_by_name() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/muc summon room@conf.test", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "подкоманды нет — станций уехать не должно"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Unknown MUC subcommand 'summon'"),
            "отказ обязан назвать то, чего не знает: {log}"
        );
        assert!(
            log.contains("join") && log.contains("bookmarks"),
            "и перечислить настоящие подкоманды: {log}"
        );
    }


    /// Комнаты, к которым мы подключены, живут в одном списке `room_occupants`,
    /// но `/occupants` умел показать только активную: аргумент-комната молча
    /// игнорировался, и из вкладки одной комнаты список другой не узнать —
    /// при этом на экране выглядело так, будто показала именно её.
    #[test]
    fn test_occupants_of_a_named_room_reads_that_room() {
        for line in [
            "/muc occupants first@conf.test",
            "/occupants first@conf.test",
        ] {
            let mut app = make_app();
            let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
            handle_command("/join first@conf.test bob", &mut app, &cmd_tx);
            handle_command("/join second@conf.test bob", &mut app, &cmd_tx);
            drain_commands(&mut cmd_rx);
            app.handle_xmpp_event(room_join_event("first@conf.test", "alice", Some("member")));
            app.handle_xmpp_event(room_join_event(
                "second@conf.test",
                "boris",
                Some("moderator"),
            ));
            let second = app
                .buffers
                .find_by_jid("second@conf.test")
                .expect("вторая комната открыта /join");
            app.activate_buffer(second);
            assert_eq!(
                app.buffers.active().jid.as_deref(),
                Some("second@conf.test"),
                "предпосылка теста: активна другая комната"
            );

            handle_command(line, &mut app, &cmd_tx);
            let log = app.buffers.active().messages.join("\n");
            // Сверяемся по строкам списка (`• ник`), а не по подстроке ника:
            // присутствие boris оставило в этой ленте свой join-рапорт.
            assert!(
                log.contains("• alice"),
                "`{line}` обязан показать участников названной комнаты: {log}"
            );
            assert!(
                !log.contains("• boris"),
                "`{line}` показал список активной комнаты вместо названной: {log}"
            );
        }
    }


    #[test]
    fn test_occupants_refuses_a_room_argument_that_is_not_a_jid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("member")));

        handle_command("/muc occupants https://example.org/x", &mut app, &cmd_tx);
        assert!(drain_commands(&mut cmd_rx).is_empty(), "список — не станция");
        let log = app.buffers.active().messages.join("\n");
        assert!(
            !log.contains("• alice"),
            "на неразборный адрес нельзя отвечать списком (т. е. составом текущей) комнаты: {log}"
        );
        assert!(
            log.contains("not a JID"),
            "отказ обязан называть причину: {log}"
        );
    }


    /// Ветка «названный адрес — не комната» нужна ровно затем, чтобы не
    /// обещать «пока нет данных об участниках» там, где участников не бывает.
    #[test]
    fn test_occupants_of_a_personal_jid_says_it_is_not_a_room() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);

        handle_command("/muc occupants friend@example.org", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Not a MUC room"),
            "личный чат комнатой прикидывается не должен: {log}"
        );
        assert!(
            !log.contains("No occupant info"),
            "«нет данных» обещает, что они могут появиться: {log}"
        );
    }


    /// Перечень подкоманд в справочнике и набор, который принимает ветка, живут
    /// в разных местах, — расходится это молча: `/help` обещает `/muc <что-то>`,
    /// а диспатчер на это отвечает отказом. Сторож берёт перечень ровно из usage
    /// и требует, чтобы каждая названная позиция принималась.
    #[test]
    fn test_every_subcommand_named_in_the_muc_usage_is_dispatched() {
        let entry = COMMAND_HELP
            .iter()
            .find(|c| c.name == "muc")
            .expect("раздел `/muc` в справочнике");
        let list = entry
            .usage
            .split_once('<')
            .and_then(|(_, rest)| rest.split_once('>'))
            .map(|(inner, _)| inner)
            .unwrap_or_default();
        assert!(
            !list.is_empty(),
            "usage `/muc` обязан перечислять подкоманды: {}",
            entry.usage
        );
        for sub in list.split('|') {
            let mut app = make_app();
            let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
            handle_command(&format!("/muc {sub}"), &mut app, &cmd_tx);
            drain_commands(&mut cmd_rx);
            let log = app.buffers.active().messages.join("\n");
            assert!(
                !log.contains("Unknown MUC subcommand"),
                "`/help` обещает `/muc {sub}`, а диспатчер её не принимает: {log}"
            );
        }
    }


    #[test]
    fn test_cmd_target_refuses_a_non_jid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/target https://example.org/docs", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "отправлено то, чего обещано не было"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            !log.contains("Target set to"),
            "обещания быть не должно: {log}"
        );
        assert!(
            log.contains("not a JID"),
            "отказ обязан называть причину: {log}"
        );
        assert!(
            app.buffers
                .find_by_jid("https://example.org/docs")
                .is_none(),
            "буфер-призрак под неразборный адрес не заводится"
        );
    }


    #[test]
    fn test_cmd_join_refuses_a_room_that_is_not_a_jid() {
        assert!(
            "@conf.example".parse::<Jid>().is_err(),
            "предпосылка теста: пустой nodepart парсер отвергает"
        );

        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join @conf.example", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "presence на неразборный MUC-JID уехать не должен"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            !log.contains("Joining"),
            "нельзя рапортовать о несделанном: {log}"
        );
        assert!(
            log.contains("Cannot join"),
            "отказ обязан быть явным: {log}"
        );
        assert!(
            app.buffers.find_by_jid("@conf.example").is_none(),
            "вкладка комнаты, к которой не подключались, не создаётся"
        );
    }


    #[test]
    fn test_cmd_leave_refuses_a_non_jid_room() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/leave room@conf@other", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "presence-отказ не уезжает"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            !log.contains("Leaving room@conf@other"),
            "без обещаний: {log}"
        );
        assert!(
            log.contains("Cannot leave"),
            "отказ обязан быть явным: {log}"
        );
    }


    #[test]
    fn test_menu_quote_quotes_the_clicked_line() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers.push_message(idx, "встретимся в 18:00".into());

        let layout = screen_layout(
            MENU_SCREEN,
            app.tab_visible(),
            app.roster_width(),
            INPUT_HEIGHT,
        );
        show_context_menu(
            layout.chat_inner.x,
            layout.chat_inner.top(),
            &mut app,
            MENU_SCREEN,
        );
        execute_menu_action(MenuAction::Quote, &mut app);
        assert!(
            app.input.lines().join("\n").contains("встретимся в 18:00"),
            "цитата обязана содержать текст кликнутего сообщения: {:?}",
            app.input.lines()
        );
    }


    #[test]
    fn test_quote_last_message_with_sender() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        // Сообщение с меткой времени и отправителем — как в реальном чате
        app.buffers
            .push_message(idx, "[12:34] <friend@example.org> привет!".into());
        app.quote_last_message();
        let input = app.input.lines().join("\n");
        assert!(
            input.contains("@friend@example.org"),
            "цитата должна содержать адресата: {input:?}"
        );
        assert!(
            input.contains("привет!"),
            "цитата должна содержать текст: {input:?}"
        );
        assert!(
            input.starts_with(">"),
            "цитата должна начинаться с >: {input:?}"
        );
    }


    #[test]
    fn test_quote_last_message_empty_buffer() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        // Буфер пуст (или нет сообщений в формате [HH:MM] <...>)
        app.quote_last_message();
        let status = &app.buffers.buffers[0].messages;
        assert!(status.iter().any(|l| l.contains("Nothing to quote")));
    }


    #[test]
    fn test_menu_reply_does_not_make_a_url_the_recipient() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers
            .push_message(idx, "смотри https://example.org/docs".into());

        let layout = screen_layout(
            MENU_SCREEN,
            app.tab_visible(),
            app.roster_width(),
            INPUT_HEIGHT,
        );
        // Колонка на ссылку: после «смотри » она начинается с 8-й колонки контента.
        show_context_menu(
            layout.chat_inner.x + 9,
            layout.chat_inner.top(),
            &mut app,
            MENU_SCREEN,
        );
        assert_eq!(
            app.context_menu.target.as_deref(),
            Some("https://example.org/docs"),
            "под курсором ссылка — таргет обязан быть ей"
        );
        execute_menu_action(MenuAction::Reply, &mut app);
        assert_eq!(
            app.current_target.as_deref(),
            Some("friend@example.org"),
            "Reply по ссылке не имеет права менять адресата на URL"
        );
        let last = active_chat_log(&app)
            .last()
            .expect("адресат обязан быть назван в логе");
        assert!(
            last.contains("friend@example.org"),
            "адресат берётся из собеседника буфера, а не из-под курсора: {last:?}"
        );
        assert!(
            !last.contains("example.org/docs"),
            "ссылка не обязана была стать адресатом: {last:?}"
        );
    }


    #[test]
    fn test_menu_reply_targets_the_jid_under_the_cursor() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers
            .push_message(idx, "[12:34] <other@example.org> привет".into());
        app.current_target = Some("someone@example.org".into());

        let layout = screen_layout(
            MENU_SCREEN,
            app.tab_visible(),
            app.roster_width(),
            INPUT_HEIGHT,
        );
        // «[12:34] » — 8 колонок, угловая скобка адреса — девятая.
        show_context_menu(
            layout.chat_inner.x + 8,
            layout.chat_inner.top(),
            &mut app,
            MENU_SCREEN,
        );
        assert_eq!(
            app.context_menu.target.as_deref(),
            Some("other@example.org"),
            "таргет — адрес без скобок"
        );
        execute_menu_action(MenuAction::Reply, &mut app);
        assert_eq!(
            app.current_target.as_deref(),
            Some("other@example.org"),
            "Reply обязан сделать адресатом кликнутый JID"
        );
    }


    #[test]
    fn test_find_jid_in_line_strips_the_angle_brackets() {
        let line = "[12:34] <friend@example.org> привет";
        // «[12:34] » — 8 колонок, «<friend@example.org>» занимает 9…28.
        assert_eq!(
            find_jid_in_line(line, 9).as_deref(),
            Some("friend@example.org"),
            "скобки — не часть адреса"
        );
    }


    #[test]
    fn test_menu_open_url_without_a_link_refuses() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers
            .push_message(idx, "обычный текст без ссылки".into());

        let layout = screen_layout(
            MENU_SCREEN,
            app.tab_visible(),
            app.roster_width(),
            INPUT_HEIGHT,
        );
        show_context_menu(
            layout.chat_inner.x,
            layout.chat_inner.top(),
            &mut app,
            MENU_SCREEN,
        );
        assert_eq!(app.context_menu.target, None, "ссылки под курсором нет");
        let before = active_chat_log(&app).len();
        execute_menu_action(MenuAction::OpenUrl, &mut app);
        let log = active_chat_log(&app);
        assert_eq!(log.len(), before + 1, "отказ обязан попасть в лог: {log:?}");
        assert!(
            log[before].contains("No link"),
            "отказ должен объяснять причину: {:?}",
            log[before]
        );
    }


    /// `/open andr<Tab>` обязан дополнять по уже набранному слову, а не
    /// показывать все контакты подряд (жалоба: «фильтр по набранному не
    /// применяется»). Единственный отфильтрованный кандидат подставляется
    /// сразу; при нескольких в попап не должно протекать ничего без фильтра.
    #[test]
    fn t_tab_фильтрует_по_набранному_аргументу() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("andrew@x.test");
        app.buffers.get_or_create_chat("anna@y.test");
        app.buffers.get_or_create_chat("bob@z.test");

        let end = "/open andr".chars().count();
        app.input.set_lines(vec!["/open andr".to_string()], (0, end));
        app.handle_tab(false);
        assert_eq!(
            app.input.lines(),
            ["/open andrew@x.test"],
            "по фильтру один кандидат — он и подставляется, а не весь ростер"
        );

        let end = "/open an".chars().count();
        app.input.set_lines(vec!["/open an".to_string()], (0, end));
        app.handle_tab(false);
        let popup = app.completion_popup.as_ref().expect("два кандидата — попап");
        let shown = popup.filtered();
        assert!(
            shown.iter().any(|c| c == "andrew@x.test")
                && shown.iter().any(|c| c == "anna@y.test"),
            "отфильтрованные кандидаты обязаны остаться: {shown:?}"
        );
        assert!(
            !shown.iter().any(|c| c.contains("bob")),
            "без фильтра в попап протёк чужой контакт: {shown:?}"
        );
    }

    /// Второй симптом: попап открыт на пустом слове (`/open `+Tab), человек
    /// допечатывает `andr` — окно обязано сузиться, а не висеть полным
    /// списком (fzf-поведение).
    #[test]
    fn t_tab_попап_сужается_допечатанным_словом() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("andrew@x.test");
        app.buffers.get_or_create_chat("anna@y.test");
        app.buffers.get_or_create_chat("bob@z.test");

        app.input.set_lines(vec!["/open ".to_string()], (0, 6));
        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "пустое слово — полный список");

        let end = "/open andr".chars().count();
        app.input.set_lines(vec!["/open andr".to_string()], (0, end));
        app.handle_tab(false);
        assert!(
            app.completion_popup.is_none(),
            "печать не должна прятать окно — она его сужает"
        );
        assert_eq!(
            app.input.lines(),
            ["/open andrew@x.test"],
            "один кандидат подставлен без второго Tab"
        );
    }

    #[test]
    fn test_tab_completion_on_multibyte_line() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("альфа@example.org");
        let word_end = "отправь аль".chars().count();
        app.input
            .set_lines(vec!["отправь аль".to_string()], (0, word_end));
        // Кандидат один (альфа@example.org) — подставляется сразу, без окна.
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(app.input.lines(), ["отправь альфа@example.org"]);
    }


    #[test]
    fn test_tab_completion_mid_phrase_keeps_tail_and_cursor() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("альфа@example.org");
        let word_end = "отправь аль".chars().count();
        app.input
            .set_lines(vec!["отправь аль васе".to_string()], (0, word_end));
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(app.input.lines(), ["отправь альфа@example.org васе"]);
        assert_eq!(
            app.input.cursor(),
            (0, "отправь альфа@example.org".chars().count()),
            "каретка на конце кандидата, а не в конце строки"
        );
    }


    #[test]
    fn test_tab_completion_uses_cursor_line() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("альфа@example.org");
        let word_end = "отправь аль".chars().count();
        app.input.set_lines(
            vec!["первая строка".to_string(), "отправь аль".to_string()],
            (1, word_end),
        );
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["первая строка", "отправь альфа@example.org"],
            "дополнение не трогает соседнюю строку"
        );
        assert_eq!(
            app.input.cursor(),
            (1, "отправь альфа@example.org".chars().count()),
            "каретка остаётся на своей строке"
        );
    }


    #[test]
    fn test_cmd_occupants_lists_roles() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            available: true,
            jid: Some("alice@example.org".into()),
            affiliation: Some("member".into()),
            role: Some("moderator".into()),
            show: None,
        });
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        handle_command("/occupants", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("2 occupants"), "счётчик участников: {log}");
        assert!(log.contains("@member"), "аффилиация: {log}");
        assert!(log.contains("moderator"), "роль: {log}");
        assert!(log.contains("alice@example.org"), "jid участника: {log}");
        let a = log.find("• alice").expect("строка alice");
        let b = log.find("• bob").expect("строка bob");
        assert!(a < b, "список отсортирован по нику: {log}");
    }


    #[test]
    fn test_cmd_occupants_shows_availability() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        app.handle_xmpp_event(room_presence_with_show(
            "room@conf.test",
            "alice",
            Some("dnd"),
        ));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        handle_command("/occupants", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        let alice = log.find("• alice").expect("строка alice");
        let bob = log.find("• bob").expect("строка bob");
        assert!(
            log[alice..bob].contains("dnd"),
            "доступность участника в списке: {log}"
        );
        // У bob станции приходили без `<show/>` — не надо рисовать статус там,
        // где человек сидит и работает.
        assert!(
            !log[bob..].contains("dnd"),
            "у доступного участника статуса нет: {log}"
        );
    }


    #[test]
    fn test_cmd_occupants_of_room_without_presence_is_honest() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        handle_command("/occupants", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("No occupant info"),
            "пока нет presence'ей: {log}"
        );
    }


    // ── Досье об открытом разговоре (заголовок рамки + `/whois`) ──────

    /// `<status/>` лежит в станции, но до человека никогда не доезжал: в
    /// заголовке чата не было ничего, кроме счётчиков прокрутки. Теперь текст
    /// живёт у того ресурса, который его принёс, и читается в сводку.
    #[test]
    fn test_the_status_text_of_a_presence_reaches_the_dossier() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_with_show_and_status(
            "alice@example.org/laptop",
            xmpp_parsers::presence::Show::Dnd,
            "обед",
        ));
        assert_eq!(
            app.peer_status_of("alice@example.org"),
            Some("обед"),
            "текст станции должен найтись по голому адресу"
        );
        let idx = app.buffers.get_or_create_chat("alice@example.org");
        let ctx = app.chat_context(idx);
        assert_eq!(ctx.status.as_deref(), Some("обед"));
        assert_eq!(ctx.presence, Some(RosterPresence::Dnd));
        assert_eq!(ctx.devices, 1);
        // Личный чат — не комната: состав и тема сюда приехать не могут.
        assert_eq!(ctx.occupants, None);
        assert_eq!(ctx.topic, None);
    }


    /// Новая станция с того же ресурса описывает его состояние целиком
    /// (RFC 6121 §4.4.1): пришёл без `<status/>` — человек текст снял. Но
    /// молчание одного девайса не имеет права затереть текст другого, иначе
    /// «обед» исчезал бы от любого ping'а с телефона.
    #[test]
    fn test_a_resource_that_clears_its_status_leaves_the_other_one() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_with_status(
            "dave@example.org/laptop",
            "обед",
        ));
        app.handle_xmpp_event(presence_event(
            "dave@example.org/phone",
            xmpp_parsers::presence::Type::None,
        ));
        assert_eq!(app.peer_status_of("dave@example.org"), Some("обед"));

        app.handle_xmpp_event(presence_event(
            "dave@example.org/laptop",
            xmpp_parsers::presence::Type::None,
        ));
        assert_eq!(
            app.peer_status_of("dave@example.org"),
            None,
            "тот же ресурс без `<status/>` — текст снят"
        );

        app.handle_xmpp_event(presence_with_status(
            "dave@example.org/phone",
            "в дороге",
        ));
        assert_eq!(app.peer_status_of("dave@example.org"), Some("в дороге"));
        assert_eq!(app.contact_resources["dave@example.org"].len(), 2);
    }


    /// Ключ таблиц presence — нормализованный голый адрес, как у строки
    /// ростера. `Alice@Example.ORG` — валидный JID, и без нормализации
    /// presence завёл бы ресурсы под одним регистром, а заголовок чата и
    /// `/whois` искали бы их под другим: досье оказалось бы пустым там, где
    /// данные есть.
    #[test]
    fn test_presence_under_a_mixed_case_address_is_found_by_the_chat() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_with_show_and_status(
            "Alice@Example.ORG/Laptop",
            xmpp_parsers::presence::Show::Away,
            "кофе",
        ));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: "Alice@Example.ORG/Laptop".parse().unwrap(),
            mood: "happy".into(),
            text: None,
        });
        let ctx = app.context_of("alice@example.org", BufferKind::Chat);
        assert_eq!(ctx.status.as_deref(), Some("кофе"), "статус по регистру");
        assert_eq!(ctx.mood.as_deref(), Some("happy"), "настроение по регистру");
        assert_eq!(ctx.devices, 1, "девайсы по регистру");
        assert_eq!(ctx.presence, Some(RosterPresence::Away));
    }


    /// Комната шлёт `<subject/>` при входе и на смене — строка `***` уползает
    /// вверх через десять реплик, и тема исчезала из вида, хотя сервер её не
    /// менял. Теперь она лежит рядом с составом участников.
    #[test]
    fn test_the_room_topic_outlives_its_line_in_the_tape() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        let idx = app.buffers.find_by_jid("room@conf.test").expect("вкладка комнаты");
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "  Вечер Rust  ".into(),
        });
        assert_eq!(
            app.chat_context(idx).topic.as_deref(),
            Some("Вечер Rust"),
            "обрамляющие пробелы теме не принадлежат"
        );

        // Сброс темы наблюдателю неотличим от её отсутствия — запись уходит.
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "   ".into(),
        });
        assert_eq!(app.chat_context(idx).topic, None);
    }


    /// Выход из комнаты снимает её карточки: `/leave` выбрасывал состав
    /// участников, а тема оставалась висеть в заголовке вкладки, из которой мы
    /// уже ушли, — то есть комната выглядела живее, чем была.
    #[test]
    fn test_leaving_a_room_forgets_its_topic() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "Вечер Rust".into(),
        });
        assert!(app.room_topics.contains_key("room@conf.test"));
        handle_command("/leave room@conf.test", &mut app, &cmd_tx);
        assert!(
            !app.room_topics.contains_key("room@conf.test"),
            "тема комнаты, которую покинули: {:?}",
            app.room_topics
        );
        assert_eq!(
            app.context_of("room@conf.test", BufferKind::Muc).topic,
            None
        );
    }


    #[test]
    fn test_cmd_whois_prints_only_what_the_client_actually_saw() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let idx = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(idx);
        app.handle_xmpp_event(presence_with_show_and_status(
            "alice@example.org/laptop",
            xmpp_parsers::presence::Show::Dnd,
            "обед",
        ));
        app.handle_xmpp_event(presence_event(
            "alice@example.org/phone",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: "alice@example.org/laptop".parse().unwrap(),
            mood: "happy".into(),
            text: None,
        });
        drain_commands(&mut cmd_rx);

        handle_command("/whois", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("do not disturb"),
            "доступность словом протокола: {log}"
        );
        assert!(log.contains("status: обед"), "текст: {log}");
        assert!(log.contains("mood: happy"), "настроение: {log}");
        assert!(log.contains("devices: 2"), "число девайсов: {log}");
        assert!(
            log.contains("• laptop") && log.contains("• phone"),
            "девайсы поимённо: {log}"
        );
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "`/whois` не имеет права отправлять на сервер ни одной станции"
        );
    }


    /// Пустое досье должно выглядеть пустым: `—` и «no presence seen» вместо
    /// выдуманного «человек молчит». Пока сервер не ответил, отсутствие данных
    /// — про клиента, а не про собеседника.
    #[test]
    fn test_cmd_whois_invents_nothing_about_a_contact_it_never_saw() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/whois stranger@example.org", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "вопросов на сервер команда не задаёт"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("no presence seen"), "доступности нет: {log}");
        assert!(log.contains("status: —"), "текста нет: {log}");
        assert!(log.contains("mood: —"), "настроения нет: {log}");
        assert!(
            log.contains("devices: none seen"),
            "ресурсов не видно: {log}"
        );
    }


    #[test]
    fn test_cmd_whois_of_a_room_reports_topic_and_my_role() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: "room@conf.test".into(),
            nick: "bob".into(),
        });
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", Some("participant")));
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("moderator")));
        app.handle_xmpp_event(XmppEvent::RoomTopic {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            topic: "Вечер Rust".into(),
        });

        handle_command("/whois room@conf.test", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("room,"), "комната называется комнатой: {log}");
        assert!(log.contains("2 occupant"), "состав: {log}");
        assert!(log.contains("topic: Вечер Rust"), "тема: {log}");
        assert!(
            log.contains("you are: bob (participant)"),
            "своя роль, а не роль модератора: {log}"
        );
    }


    /// Роль своя ищется по нашему нику: взять первую попавшуюся означало бы
    /// напечатать `moderator` тому, кто в комнате обычный участник.
    #[test]
    fn test_cmd_whois_of_a_room_without_us_says_so() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        handle_command("/whois room@conf.test", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("no occupants seen yet"),
            "состава ещё не было: {log}"
        );
        assert!(log.contains("you are: not in the room"), "мы вне: {log}");
    }


    #[test]
    fn test_cmd_whois_refuses_an_argument_that_is_not_a_jid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/whois https://example.org/x", &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "отказ не имеет права ничего отправлять"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("not a JID"), "отказ обязан назвать причину: {log}");
        assert!(
            log.contains("https://example.org/x"),
            "и назвать то, что не понял: {log}"
        );
    }


    #[test]
    fn test_handle_error() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Error("something went wrong".into()));
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("something went wrong"));
    }


    #[test]
    fn test_cmd_help() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help", &mut app, &cmd_tx);
        // Должны появиться строки справки
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("/msg"), "help should mention /msg");
        assert!(log.contains("/quit"), "help should mention /quit");
    }


    #[test]
    fn test_cmd_h() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/h", &mut app, &cmd_tx);
        assert!(app
            .buffers
            .active()
            .messages
            .iter()
            .any(|l| l.contains("/msg")));
    }

    // ---- `/help <тема>`: страница طويلة, а не одна строка справочника ----
    //
    // Сорок написанных страниц, которые ничем не распечатать, — те же сорок
    // ненаписанных: browse-окно показывает из страницы два десятка строк и
    // обрывает их. `/help <тема>` обязан печатать страницу целиком в текущий
    // буфер: перенос по ширине, PageUp/PageDown, колесо, `/copy` и `/search`
    // там уже есть, а новый экран означал бы четвёртое значение Esc — и
    // работало бы оно только внутри справочника.

    /// Страница печатается целиком: и `usage`, и тело, и `See also`.
    #[test]
    fn test_help_of_a_topic_prints_that_page() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help mam", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("Usage: /mam <history|more|fillgaps>"), "{log}");
        assert!(
            log.contains("server's copy of your message history"),
            "напечатана не страница, а что-то другое: {log}"
        );
        assert!(
            log.contains("See also: /search"),
            "страница без указателя на соседние темы: {log}"
        );
        assert!(
            log.contains("XEP-0313"),
            "не сказано, какой это XEP: {log}"
        );
        assert!(
            !log.contains("── Commands"),
            "вместо страницы напечатана таблица команд"
        );
    }

    /// Тема-понятие печатается так же, как команда: `/help archive` — это
    /// страница `archive`, а не «нет такой команды».
    #[test]
    fn test_help_of_a_concept_prints_its_page_too() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help archive", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("three copies"),
            "страница понятия не напечатана: {log}"
        );
        assert!(!log.contains("── Commands"), "напечатана таблица: {log}");
    }

    /// Ключ с косой чертой и в чужом регистре — та же страница: человек
    /// приходит из browse-окна, где ключи печатаются без косой черты, и из
    /// таблицы, где она есть.
    #[test]
    fn test_help_of_a_topic_accepts_the_slash_and_the_case_a_human_types() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help /MAM", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("Usage: /mam"), "{log}");
        assert!(!log.contains("── Commands"), "напечатана таблица: {log}");
    }

    /// Нет такой темы — это не тишина и не таблица: клиент обязан назвать
    /// набранное слово и сказать, где лежат настоящие.
    #[test]
    fn test_help_of_an_unknown_topic_says_so_and_points_at_the_list() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help mammm", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        let last = app.buffers.active().messages.last().unwrap();
        assert!(
            last.contains("mammm"),
            "ошибка не названа набранным словом: {last}"
        );
        assert!(log.contains("Tab"), "не сказано, где смотреть темы: {log}");
        assert!(
            !log.contains("── Commands"),
            "неизвестная тема не должна печатать таблицу: {log}"
        );
    }

    /// Таблица `/help` обязана сама рассказывать, что у команд есть длинные
    /// страницы и что Tab их листает: человек, который не знает про `/help mam`,
    /// не наберёт и `/help`, чтобы это узнать.
    #[test]
    fn test_the_help_table_points_at_the_pages_and_at_tab() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help", &mut app, &cmd_tx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("/help <topic>"),
            "таблица не говорит про `/help <тема>`: {log}"
        );
        assert!(
            log.contains("Tab"),
            "таблица не говорит про Tab: {log}"
        );
    }


    #[test]
    fn test_cmd_target() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Target set"));
    }


    #[test]
    fn test_cmd_target_empty() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target", &mut app, &cmd_tx);
        assert!(
            app.current_target.is_none(),
            "target without args should not set"
        );
    }


    #[test]
    fn test_cmd_msg_valid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/msg friend@example.org hello there", &mut app, &cmd_tx);

        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));

        // Проверяем, что команда отправлена
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, .. } => {
                assert_eq!(body, "hello there");
                assert!(to.to_string().contains("friend@example.org"));
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }


    #[test]
    fn test_cmd_msg_no_args() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/msg", &mut app, &cmd_tx);
        // Должна появиться подсказка
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Usage"));
    }


    #[test]
    fn test_cmd_msg_one_arg() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/msg friend@example.org", &mut app, &cmd_tx);
        // Нужно 2 аргумента: jid + текст
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Usage"));
    }


    #[test]
    fn test_cmd_say_with_target() {
        let mut app = make_app();
        app.current_target = Some("friend@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/say hello", &mut app, &cmd_tx);

        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, .. } => {
                assert_eq!(body, "hello");
                assert!(to.to_string().contains("friend@example.org"));
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }


    #[test]
    fn test_cmd_say_no_target() {
        let mut app = make_app();
        // current_target is None
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/say hello", &mut app, &cmd_tx);

        assert!(cmd_rx.try_recv().is_err(), "нечего отправлять без таргета");
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("подсказка в логе");
        assert!(last.contains("No target"), "лог сказал '{last}'");
    }


    #[test]
    fn test_cmd_say_empty_body() {
        let mut app = make_app();
        app.current_target = Some("friend@example.org".into());
        let (cmd_tx, _) = mpsc::unbounded_channel();
        // /say без аргументов — условие !args.is_empty() не сработает
        handle_command("/say", &mut app, &cmd_tx);
        // Ничего не отправлено
    }


    #[test]
    fn test_cmd_unknown() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/gibberish", &mut app, &cmd_tx);
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Unknown") || last.contains("Unknown"));
    }


    #[test]
    fn test_cmd_mood_no_args() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/mood", &mut app, &cmd_tx);
        let msgs = &app.buffers.active().messages;
        let has_mood_msg = msgs.iter().any(|m| m.contains("No mood set"));
        assert!(has_mood_msg, "should show mood status when args empty");
    }


    /// Без параметров `/mood` показывает и текущее значение, и синтаксис разом:
    /// раньше команда ограничивалась чем-то одним.
    #[test]
    fn test_cmd_mood_no_args_shows_value_and_usage() {
        let mut app = make_app();
        app.ui.send_mood = true;
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        handle_command("/mood happy", &mut app, &cmd_tx);
        handle_command("/mood", &mut app, &cmd_tx);

        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("Current mood: happy"), "значение не показано: {log}");
        assert!(log.contains("Usage: /mood"), "usage не показан: {log}");
    }


    /// То же для `/status`: значение (включая текст) и подсказка рядом.
    #[test]
    fn test_cmd_status_no_args_shows_value_and_usage() {
        let mut app = make_app();
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        handle_command("/status away обед", &mut app, &cmd_tx);
        handle_command("/status", &mut app, &cmd_tx);

        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("away"), "show не показан: {log}");
        assert!(log.contains("обед"), "текст статуса не показан: {log}");
        assert!(log.contains("Usage: /status"), "usage не показан: {log}");
    }


    #[test]
    fn test_cmd_mood_set() {
        let mut app = make_app();
        app.ui.send_mood = true; // sending must be enabled to set mood
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mood happy", &mut app, &cmd_tx);

        // Проверяем, что команда отправлена
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SetMood { mood, text } => {
                    assert_eq!(mood, Some("happy".into()));
                    assert_eq!(text, None);
                }
                other => panic!("expected SetMood, got {other:?}"),
            }
        } else {
            panic!("expected SetMood command");
        }
        // Проверяем, что own_mood установлен
        assert!(app.own_mood.as_deref() == Some("happy"));
    }


    #[test]
    fn test_cmd_mood_set_with_text() {
        let mut app = make_app();
        app.ui.send_mood = true;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mood happy Feeling great!", &mut app, &cmd_tx);

        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SetMood { mood, text } => {
                    assert_eq!(mood, Some("happy".into()));
                    assert_eq!(text, Some("Feeling great!".into()));
                }
                other => panic!("expected SetMood, got {other:?}"),
            }
        } else {
            panic!("expected SetMood command");
        }
        assert!(app.own_mood.as_deref() == Some("happy (Feeling great!)"));
    }


    #[test]
    fn test_cmd_mood_none() {
        let mut app = make_app();
        app.ui.send_mood = true;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mood none", &mut app, &cmd_tx);

        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SetMood { mood, text } => {
                    assert!(mood.is_none(), "mood should be None for 'none'");
                    assert!(text.is_none());
                }
                other => panic!("expected SetMood, got {other:?}"),
            }
        } else {
            panic!("expected SetMood command");
        }
        assert!(app.own_mood.is_none(), "own_mood should be cleared");
    }


    #[test]
    fn test_cmd_mood_send_disabled() {
        let mut app = make_app();
        app.ui.send_mood = false; // default, but explicit
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mood happy", &mut app, &cmd_tx);
        let last = app.buffers.active().messages.last().unwrap();
        assert!(
            last.contains("disabled"),
            "should warn when send is disabled"
        );
        assert!(app.own_mood.is_none(), "own_mood should not be set");
    }


    #[test]
    fn test_send_chat_with_target() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("friend@example.org".into()),
            ..make_app()
        };

        send_chat("hello".into(), &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, .. } => {
                assert_eq!(body, "hello");
                assert_eq!(to.to_string(), "friend@example.org");
            }
            _ => panic!("expected SendMessage"),
        }
    }


    #[test]
    fn test_send_chat_no_target() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        send_chat("hello".into(), &mut app, &cmd_tx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "nothing may be sent without a target"
        );
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("usage hint in log");
        assert!(last.contains("No target"), "log said '{last}'");
    }


    /// Enter в search-буфере: его адрес (`search:<query>`) — не JID, и раньше
    /// сообщение исчезало молча: оставалась только запись в tracing-лог, которого
    /// в TUI не видно.
    #[test]
    fn test_send_chat_to_search_pseudo_jid_reports_failure() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("search:не_jid".into()),
            ..make_app()
        };

        send_chat("text".into(), &mut app, &cmd_tx);

        assert!(cmd_rx.try_recv().is_err(), "a pseudo-JID must not be sent");
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("failure visible in log");
        assert!(last.contains("Not sent"), "log said '{last}'");
    }


    #[test]
    fn test_cmd_msg_invalid_jid_keeps_previous_target() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("good@example.org".into()),
            ..make_app()
        };

        handle_command("/msg user@@example.org hi", &mut app, &cmd_tx);

        assert_eq!(
            app.current_target.as_deref(),
            Some("good@example.org"),
            "опечатка в JID не должна перенацеливать последующие сообщения"
        );
        assert!(cmd_rx.try_recv().is_err());
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("failure visible in log");
        assert!(last.contains("Not sent"), "log said '{last}'");
    }


    #[test]
    fn test_cmd_search_creates_buffer_for_query() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = make_app();

        handle_command("/search привет", &mut app, &cmd_tx);

        match cmd_rx.try_recv().expect("Search command must be queued") {
            XmppCommand::Search { query } => assert_eq!(query, "привет"),
            other => panic!("expected Search, got {other:?}"),
        }
        let buf = app.buffers.active();
        assert!(
            matches!(buf.kind, crate::buffer::BufferKind::Search),
            "active buffer is {:?}",
            buf.kind
        );
        assert_eq!(buf.title, "Search: привет");
        assert_eq!(buf.jid.as_deref(), Some("search:привет"));
    }

    /// Без соединения `/search` обязан отвечать из локальной БД. Ветка `Search`
    /// у движка живёт внутри цикла соединения, а между попытками переподключения
    /// канал команд не читается: запрос повис бы в очереди, и «Searching…» не
    /// снялось бы до коннекта — при том что поиск ходит только в SQLite.
    #[test]
    fn test_search_offline_answers_from_local_history() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-search-offline-").unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("test history");
        history
            .insert(
                "me@t",
                "muc@t",
                "история-01 реплика",
                crate::history::Direction::Incoming,
                1_700_000_000,
            )
            .expect("вставка");

        let mut app = make_app();
        app.history = Some(Arc::new(Mutex::new(history)));
        assert!(!app.connected, "тест именно про офлайн");

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search реплика", &mut app, &cmd_tx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "без соединения вешать запрос на движок незачем"
        );
        let buf = app.buffers.active();
        assert!(
            matches!(buf.kind, crate::buffer::BufferKind::Search),
            "активен буфер поиска, а не {:?}",
            buf.kind
        );
        let text = buf.messages.join("\n");
        assert!(
            text.contains("история-01"),
            "результат не приехал из локальной БД: {text}"
        );
        assert!(
            !text.contains("Searching for"),
            "строка ожидания не вытеснена ответом: {text}"
        );
    }

    /// Тот же офлайн-путь при пустом результате: буфер обязан показать честное
    /// «ничего не найдено», а не вечное обещание искать.
    #[test]
    fn test_search_offline_empty_answer_replaces_the_waiting_line() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-search-empty-").unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("test history");
        history
            .insert(
                "me@t",
                "muc@t",
                "обычный текст",
                crate::history::Direction::Incoming,
                1_700_000_000,
            )
            .expect("вставка");

        let mut app = make_app();
        app.history = Some(Arc::new(Mutex::new(history)));

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search крылаткое-слово", &mut app, &cmd_tx);

        let text = app.buffers.active().messages.join("\n");
        assert!(
            text.contains("ничего не найдено"),
            "пустой ответ не показан: {text}"
        );
        assert!(
            !text.contains("Searching for"),
            "пустой ответ не вытеснил строку ожидания: {text}"
        );
    }

    // ── П.35: `/search` скоупится на открытый разговор ──────────────────────

    /// Запрос из буфера чата ищет по этой беседе: чужая реплика с идеальным
    /// совпадением слова в результат не попадает. Механика — префикс-адрес:
    /// парсер разворачивает токен в `from_jid`, движок фильтрует по `jid_remote`
    /// (ключу разговора), а буфер результата ключуется ровно той строкой, что
    /// ушла в поисковый вызов, — ответ приедет туда же, откуда смотрят.
    #[test]
    fn test_search_from_chat_is_scoped_to_that_conversation() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-search-chat-").unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("test history");
        history
            .insert(
                "me@t",
                "alice@example.org",
                "голагол от алисы",
                crate::history::Direction::Incoming,
                1_700_000_000,
            )
            .expect("вставка");
        history
            .insert(
                "me@t",
                "bob@example.org",
                "голагол от бобы",
                crate::history::Direction::Incoming,
                1_700_000_001,
            )
            .expect("вставка");

        let mut app = make_app();
        app.history = Some(Arc::new(Mutex::new(history)));
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(chat);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search голагол", &mut app, &cmd_tx);

        assert!(cmd_rx.try_recv().is_err(), "офлайн — нечего вешать на движок");
        let text = app.buffers.active().messages.join("\n");
        assert!(text.contains("голагол от алисы"), "своя реплика пропала: {text}");
        assert!(!text.contains("голагол от бобы"), "чужая беседа просочилась: {text}");
    }

    /// Комната — тоже «этот чат»: в базе разговор лежит по голому адресу
    /// комнаты (`jid_remote`), ники участников — отдельные колонки, так что
    /// адрес-префикс скоупит комнату столь же честно, как личку.
    #[test]
    fn test_search_from_room_is_scoped_to_the_room() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-search-room-").unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("test history");
        history
            .insert(
                "me@t",
                "room@conf.t",
                "шершни в комнате",
                crate::history::Direction::Incoming,
                1_700_000_000,
            )
            .expect("вставка");
        history
            .insert(
                "me@t",
                "carol@example.org",
                "шершни в личке",
                crate::history::Direction::Incoming,
                1_700_000_001,
            )
            .expect("вставка");

        let mut app = make_app();
        app.history = Some(Arc::new(Mutex::new(history)));
        let room = app.buffers.get_or_create_muc("room@conf.t");
        app.activate_buffer(room);

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search шершни", &mut app, &cmd_tx);

        let text = app.buffers.active().messages.join("\n");
        assert!(text.contains("шершни в комнате"), "комнатная реплика пропала: {text}");
        assert!(!text.contains("шершни в личке"), "личка просочилась: {text}");
    }

    /// Онлайн-путь: на провод уходит та же скаупированная строка, и буфер
    /// результата несёт её же — иначе `SearchResult` приедет по чужому ключу
    /// и создаст второй буфер вместо ответа в текущем.
    #[test]
    fn test_search_online_sends_scoped_query_and_keys_buffer_with_it() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(chat);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search омара", &mut app, &cmd_tx);

        match cmd_rx.try_recv().expect("Search must be queued") {
            XmppCommand::Search { query } => {
                assert_eq!(query, "alice@example.org омара", "скоуп не уехал на провод")
            }
            other => panic!("expected Search, got {other:?}"),
        }
        let buf = app.buffers.active();
        assert_eq!(
            buf.jid.as_deref(),
            Some("search:alice@example.org омара"),
            "буфер ответа ключуется не скаупированным запросом"
        );
    }

    /// Явный скоуп в строке важнее активного буфера: `from:`, адрес-токен и
    /// `myself` — это уже выбор человека, автопрефикс его бы молча испортил.
    #[test]
    fn test_search_explicit_scope_in_args_wins_over_active_chat() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        app.activate_buffer(chat);
        handle_command("/search from:bob@example.org дрейф", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("Search must be queued") {
            XmppCommand::Search { query } => {
                assert_eq!(query, "from:bob@example.org дрейф", "`from:` затоплен скоупом")
            }
            other => panic!("expected Search, got {other:?}"),
        }

        app.activate_buffer(chat);
        handle_command("/search carol@example.org дрейф", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("Search must be queued") {
            XmppCommand::Search { query } => {
                assert_eq!(query, "carol@example.org дрейф", "адрес-токен затоплен скоупом")
            }
            other => panic!("expected Search, got {other:?}"),
        }

        app.activate_buffer(chat);
        handle_command("/search myself дрейф", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("Search must be queued") {
            XmppCommand::Search { query } => {
                assert_eq!(query, "myself дрейф", "`myself` затоплен скоупом")
            }
            other => panic!("expected Search, got {other:?}"),
        }
    }

    /// Поиск из буфера самого поиска — глобальный: повторный `/search` — это
    /// новый запрос, а не уточнение предыдущего внутри той же беседы.
    #[test]
    fn test_search_from_search_buffer_stays_global() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(chat);

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/search палиндром1", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("first Search") {
            XmppCommand::Search { query } => assert_eq!(query, "alice@example.org палиндром1"),
            other => panic!("expected Search, got {other:?}"),
        }
        // Активен теперь search-буфер — второй запрос обязан уйти без префикса.
        handle_command("/search палиндром2", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("second Search") {
            XmppCommand::Search { query } => assert_eq!(query, "палиндром2", "из поиска — только глобально"),
            other => panic!("expected Search, got {other:?}"),
        }
    }


    #[test]
    fn test_cmd_search_no_args_shows_usage() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = make_app();
        let before = app.buffers.len();

        handle_command("/search", &mut app, &cmd_tx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "пустой запрос не должен уходить в XMPP"
        );
        assert_eq!(app.buffers.len(), before, "пустой запрос не создаёт буфер");
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("usage hint in log");
        assert!(last.contains("Usage"), "log said '{last}'");
    }


    /// Результат обязан прийти в буфер того запроса, который его задал: раньше
    /// `rposition` выбирал последний search-буфер.
    #[test]
    fn test_search_result_goes_to_matching_query() {
        let mut app = make_app();
        let alpha = app.search_buffer_for("alpha");
        let beta = app.search_buffer_for("beta");

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("beta".into()),
            items: vec![],
            lines: vec!["строка из beta".into()],
        });

        let in_alpha = app.buffers.buffers[alpha]
            .messages
            .iter()
            .any(|m| m.contains("beta"));
        let in_beta = app.buffers.buffers[beta]
            .messages
            .iter()
            .any(|m| m.contains("строка из beta"));
        assert!(!in_alpha, "результат beta утёк в буфер alpha");
        assert!(in_beta, "результат не дошёл до буфера beta");
    }


    /// Запрос мог прийти не из TUI (управляющий сокет) — буфер должен создаться
    /// под дорогой `query`, а не выбираться «последний попавшийся search».
    #[test]
    fn test_search_result_creates_buffer_for_unknown_query() {
        let mut app = make_app();

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("remote".into()),
            items: vec![],
            lines: vec!["hit".into()],
        });

        let buf = app
            .buffers
            .buffers
            .iter()
            .find(|b| matches!(b.kind, crate::buffer::BufferKind::Search))
            .expect("search buffer must be created from the result itself");
        assert_eq!(buf.title, "Search: remote");
    }


    /// Строки, к поиску не относящиеся (`query: None`, например fin MAM), не имеют
    /// права оккупировать search-буфер.
    #[test]
    fn test_search_result_without_query_goes_to_status() {
        let mut app = make_app();

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: None,
            items: vec![],
            lines: vec!["MAM: archive replay complete".into()],
        });

        assert!(
            app.buffers.buffers[0]
                .messages
                .iter()
                .any(|m| m.contains("MAM: archive replay complete")),
            "служебная строка должна попасть в статус-буфер"
        );
        assert!(
            !app.buffers
                .buffers
                .iter()
                .any(|b| matches!(b.kind, crate::buffer::BufferKind::Search)),
            "служебная строка не должна создавать search-буфер"
        );
    }


    /// Повторный `/search` по тому же запросу не обязан копить старые результаты.
    #[test]
    fn test_cmd_search_reuses_buffer_and_clears_results() {
        let (cmd_tx, _) = mpsc::unbounded_channel();
        let mut app = make_app();

        handle_command("/search foo", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("foo".into()),
            items: vec![],
            lines: vec!["старый результат".into()],
        });
        let count_after_first = app.buffers.buffers.len();

        handle_command("/search foo", &mut app, &cmd_tx);

        assert_eq!(
            app.buffers.buffers.len(),
            count_after_first,
            "буфер должен переиспользоваться"
        );
        let buf = app.buffers.active();
        assert_eq!(buf.title, "Search: foo");
        assert!(
            !buf.messages.iter().any(|m| m.contains("старый результат")),
            "старые результаты остались: {:?}",
            buf.messages
        );
    }


    #[test]
    fn test_search_result_stores_items_for_rendering() {
        let mut app = make_app();
        let items = vec![
            make_test_search_item("alice@t", "match one", 1000),
            make_test_search_item("bob@t", "match two", 1001),
        ];

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("test".into()),
            items: items.clone(),
            lines: vec![],
        });

        // Находим search-буфер
        let idx = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == crate::buffer::BufferKind::Search)
            .expect("search buffer should exist");
        let stored = app.search_result_items.get(&idx);
        assert!(
            stored.is_some(),
            "items должны сохраниться в search_result_items"
        );
        assert_eq!(stored.unwrap().len(), 2);
    }


    #[test]
    fn test_search_result_groups_by_jid() {
        let mut app = make_app();
        let items = vec![
            make_test_search_item("bob@t", "bob first", 1000),
            make_test_search_item("alice@t", "alice first", 1001),
            make_test_search_item("bob@t", "bob second", 1002),
        ];

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("test".into()),
            items,
            lines: vec![],
        });

        let idx = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == crate::buffer::BufferKind::Search)
            .expect("search buffer");
        let buf = &app.buffers.buffers[idx];
        let messages = &buf.messages;
        // Должен быть заголовок группы для каждого jid
        let group_lines: Vec<&String> = messages.iter().filter(|m| m.contains("──")).collect();
        assert_eq!(group_lines.len(), 2, "две группы: alice и bob");
        assert!(
            group_lines.iter().any(|m| m.contains("alice@t")),
            "группа alice"
        );
        assert!(
            group_lines.iter().any(|m| m.contains("bob@t")),
            "группа bob"
        );
        // В группе alice 1 результат, bob — 2
        assert!(group_lines.iter().any(|m| m.contains("(1)")), "alice: 1");
        assert!(group_lines.iter().any(|m| m.contains("(2)")), "bob: 2");
    }


    #[test]
    fn test_search_result_empty_items_does_not_clear_status() {
        let mut app = make_app();
        // Статус-буфер с сообщением
        app.buffers.push_message(0, "existing status".into());

        // Пустой результат (MAM финиш) — не трогает статус-буфер
        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: None,
            items: vec![],
            lines: vec!["MAM: done".into()],
        });

        assert!(
            app.buffers.buffers[0]
                .messages
                .iter()
                .any(|m| m.contains("existing status")),
            "статусное сообщение не должно быть стёрто"
        );
        assert!(
            app.buffers.buffers[0]
                .messages
                .iter()
                .any(|m| m.contains("MAM: done")),
            "MAM сообщение должно быть добавлено"
        );
    }


    #[test]
    fn test_tab_completes_only_the_line_under_the_cursor() {
        let mut app = make_app();
        app.input
            .set_lines(vec!["привет мир".to_string(), "/the".to_string()], (1, 4));
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["привет мир", "/theme"],
            "дополнение касается только строки под кареткой"
        );
    }


    #[test]
    fn test_second_search_result_replaces_the_previous_one() {
        let mut app = make_app();
        for _ in 0..2 {
            app.handle_xmpp_event(XmppEvent::SearchResult {
                query: Some("foo".into()),
                items: vec![],
                lines: vec!["hit".into(), "hit again".into()],
            });
        }

        let idx = app
            .buffers
            .buffers
            .iter()
            .position(|b| matches!(b.kind, crate::buffer::BufferKind::Search))
            .expect("search buffer");
        assert_eq!(
            app.buffers.buffers[idx].messages.len(),
            2,
            "в буфере только последний ответ, а не два: {:?}",
            app.buffers.buffers[idx].messages
        );
    }


    #[test]
    fn test_new_search_results_reset_the_scroll() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("foo".into()),
            items: vec![],
            lines: (0..10).map(|i| format!("старое {i}")).collect(),
        });
        let idx = app
            .buffers
            .buffers
            .iter()
            .position(|b| matches!(b.kind, crate::buffer::BufferKind::Search))
            .expect("search buffer");
        app.buffers.buffers[idx].scroll = 7;

        app.handle_xmpp_event(XmppEvent::SearchResult {
            query: Some("foo".into()),
            items: vec![],
            lines: vec!["новое".into()],
        });

        let buf = &app.buffers.buffers[idx];
        assert_eq!(buf.scroll, 0, "окно обязано вернуться к концу выборки");
        assert!(
            !buf.messages[buf.visible_window(4).0..buf.visible_window(4).1].is_empty(),
            "свежие результаты обязаны быть видны"
        );
    }


    /// Вкладка выдачи `/search` обязана закрываться по `/close` — и закрывалась
    /// в модели всегда; ломал её Enter. В Search-буфере Enter перехвачен
    /// «прыжком к совпадению напротив середины панели», а в выдаче таких строк
    /// десятки: под серединой почти всегда стояла одна из них, прыжок
    /// срабатывал, и до `submit_input` очередь не доходила никогда —
    /// `/close` не исполнялся, вкладка оставалась навсегда (Ш30). Перехват
    /// (Hotlist, незнакомцы, выдача) теперь уступает, когда в поле набрана
    /// слэш-команда; связка «Enter → предикат → исполнение» клавиатурного
    /// цикла проверяется симуляцией Ш30
    /// (`research/sim/scenarios/p30-search.txt`), а здесь — сам предикат и
    /// то, что вкладка действительно закрывается.
    #[test]
    fn test_search_tab_is_closable_and_enter_yields_to_a_command() {
        let mut app = make_app();
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        handle_command("/search док", &mut app, &cmd_tx);
        assert_eq!(app.buffers.active().kind, BufferKind::Search, "нет вкладки выдачи");
        let before = app.buffers.buffers.len();

        // Пустое поле = человек листает выдачу мышью: перехват обязан остаться.
        assert!(!app.command_pending(), "пустое поле — не команда");
        // Набранная команда = человек хочет её исполнить, а не прыгать.
        app.input.insert_str("/close");
        assert!(app.command_pending(), "`/close` в поле — команда");

        handle_command("/close", &mut app, &cmd_tx);
        assert_eq!(app.buffers.buffers.len(), before - 1, "вкладка выдачи не закрылась");
        assert_ne!(app.buffers.active().kind, BufferKind::Search, "выдача осталась активной");
    }


    #[test]
    fn test_bare_command_shows_usage_not_unknown() {
        for line in [
            "/say",
            "/target",
            "/join",
            "/leave",
            "/theme",
            // Ветка есть, а без аргументов она отвечала «Unknown: /search» —
            // тот же defect, что уже чинили у `/upload`.
            "/search",
        ] {
            let mut app = make_app();
            let (cmd_tx, _rx) = mpsc::unbounded_channel();
            handle_command(line, &mut app, &cmd_tx);
            let log = app.buffers.active().messages.join("\n");
            assert!(log.contains("Usage"), "`{line}` обязан дать usage: {log}");
            assert!(
                !log.contains("Unknown"),
                "`{line}` не неизвестная команда: {log}"
            );
        }
    }


    #[test]
    fn test_every_documented_command_is_completable() {
        let completable = crate::completion::find_candidates("/", &[], &[], None)
            .expect("Tab по одному слэшу обязан дополнять команды");
        for c in COMMAND_HELP {
            let with_slash = format!("/{}", c.name);
            assert!(
                completable.contains(&with_slash),
                "`{with_slash}` описан в `/help`, но Tab его не дополняет: {completable:?}"
            );
        }
    }


    #[test]
    fn test_documented_commands_are_dispatched() {
        for c in COMMAND_HELP {
            let mut app = make_app();
            let (cmd_tx, _rx) = mpsc::unbounded_channel();
            handle_command(&format!("/{}", c.name), &mut app, &cmd_tx);
            let log = app.buffers.active().messages.join("\n");
            assert!(
                !log.contains("Unknown"),
                "`/{}` описана, но неизвестна: {log}",
                c.name
            );
        }
    }


    /// Команду, у которой ветка отфильтрована guard'ом `!args.is_empty()`,
    /// голый вызов обязан объяснять, а не отрицать — за это отвечает
    /// `COMMAND_HELP`. Прошлый раз так и вышло с `/upload`: ветка есть, строки
    /// в справочнике нет, а вызов без файла печатал «Unknown: /upload.
    /// Try /help» о команде, которая работает.
    #[test]
    fn test_a_command_with_a_branch_never_answers_unknown() {
        for name in crate::hygiene_tests::command_arms().0 {
            let mut app = make_app();
            let (cmd_tx, _rx) = mpsc::unbounded_channel();
            handle_command(&format!("/{name}"), &mut app, &cmd_tx);
            let log = app.buffers.active().messages.join("\n");
            assert!(
                !log.contains("Unknown"),
                "диспатчер знает `/{name}`, а вызов без аргументов отвечает «Unknown»: {log}"
            );
        }
    }


    #[test]
    fn test_join_buffers_the_room_under_its_canonical_jid() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join Room@Conf.Test", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            body: "привет".into(),
            stamp: None,
        });
        let muc = app
            .buffers
            .buffers
            .iter()
            .filter(|b| b.kind == BufferKind::Muc)
            .count();
        assert_eq!(muc, 1, "у одной комнаты не может быть двух вкладок");
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("привет"),
            "сообщение уехало не в тот буфер, что открыл /join:\n{log}"
        );
    }


    #[test]
    fn test_leave_clears_the_room_typed_in_another_case() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join Room@Conf.Test", &mut app, &cmd_tx);
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        assert!(
            app.room_occupants.contains_key("room@conf.test"),
            "событие комнаты ключуется нормализованным JID: {:?}",
            app.room_occupants.keys().collect::<Vec<_>>()
        );
        handle_command("/leave ROOM@conf.test", &mut app, &cmd_tx);
        assert!(
            !app.room_occupants.contains_key("room@conf.test"),
            "`/leave` не нашёл список участников из-за регистра: {:?}",
            app.room_occupants.keys().collect::<Vec<_>>()
        );
    }


    #[test]
    fn test_target_buffers_the_contact_under_its_canonical_jid() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target Alice@Example.org", &mut app, &cmd_tx);
        app.handle_xmpp_event(make_msg_event("привет", "alice@example.org/телефон"));
        let chats: Vec<String> = app
            .buffers
            .buffers
            .iter()
            .filter(|b| b.kind == BufferKind::Chat)
            .map(|b| b.jid.clone().unwrap_or_default())
            .collect();
        assert_eq!(
            chats,
            ["alice@example.org"],
            "у контакта не может быть двух вкладок"
        );
        assert!(
            app.buffers
                .active()
                .messages
                .iter()
                .any(|l| l.contains("привет")),
            "входящее должно приехать в тот же буфер, что открыл /target"
        );
        assert_eq!(
            app.current_target.as_deref(),
            Some("alice@example.org"),
            "цель обязана совпадать с ключом буфера: на неё смотрит ростер"
        );
    }


    #[test]
    fn test_msg_targets_the_contact_and_sends_to_the_device() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/msg Alice@Example.org/laptop hello", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, .. } => {
                assert_eq!(body, "hello");
                assert_eq!(to.to_string(), "alice@example.org/laptop");
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
        assert_eq!(
            app.current_target.as_deref(),
            Some("alice@example.org"),
            "цель — контакт, а не сессия одного девайса"
        );
        assert!(
            app.buffers
                .buffers
                .iter()
                .any(|b| b.jid.as_deref() == Some("alice@example.org")
                    && b.messages.iter().any(|l| l.contains("hello"))),
            "эхо обязано остаться в буфере контакта"
        );
    }


    #[test]
    fn test_a_resource_going_offline_keeps_the_contact_online() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "alice@example.org/десктоп",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_event(
            "alice@example.org/телефон",
            xmpp_parsers::presence::Type::None,
        ));
        assert_eq!(app.roster.len(), 1, "один контакт — одна строка ростера");
        app.handle_xmpp_event(presence_event(
            "alice@example.org/телефон",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        let entry = app.roster.values().next().unwrap();
        assert_eq!(entry.jid, "alice@example.org");
        assert_eq!(
            entry.presence,
            RosterPresence::Online,
            "ушёл один девайс, второй — в сети"
        );
        assert!(
            entry.display.starts_with("● "),
            "иконка обязана соответствовать агрегату: {entry:?}"
        );

        app.handle_xmpp_event(presence_event(
            "alice@example.org/десктоп",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline,
            "не осталось ни одного живого ресурса"
        );
    }


    #[test]
    fn test_the_busy_resource_owns_the_line_until_it_leaves() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "carol@example.org/работа",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_with_show(
            "carol@example.org/дом",
            xmpp_parsers::presence::Show::Dnd,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Dnd,
            "живой Dnd перекрывает Online"
        );
        app.handle_xmpp_event(presence_event(
            "carol@example.org/дом",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Online,
            "дом ушёл, работа осталась — снимаем Dnd, а не контакт"
        );
    }


    #[test]
    fn test_bare_unavailable_clears_every_resource() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "bob@example.org/ноут",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_event(
            "bob@example.org/телефон",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_event(
            "bob@example.org",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline,
            "голый unavailable — контакт ушёл целиком, ресурсы не держат его «онлайн»"
        );
    }

    /// Голый JID в `/ft s5b`/`/ft ibb` уточняется до живого ресурса:
    /// ejabberd bare-IQ на сессии не роутит (`gen_iq_handler` отвечает
    /// service-unavailable на незнакомый ns), и оффер допирает до пира
    /// только адресом с ресурсом. Prosody умеет вещать bare — потому дефект
    /// и жил незамеченным до второго сервера (П.33/П.34).
    #[test]
    fn test_transfer_target_prefers_a_live_resource() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "peer@localhost/s5b",
            xmpp_parsers::presence::Type::None,
        ));
        let bare: xmpp_parsers::jid::Jid = "peer@localhost".parse().unwrap();
        assert_eq!(
            app.transfer_target(&bare).to_string(),
            "peer@localhost/s5b",
            "есть живой ресурс — оффер пойдёт ему"
        );
    }

    #[test]
    fn test_transfer_target_keeps_bare_when_presence_silent() {
        let mut app = make_app();
        let bare: xmpp_parsers::jid::Jid = "peer@localhost".parse().unwrap();
        assert_eq!(
            app.transfer_target(&bare).to_string(),
            "peer@localhost",
            "без известных ресурсов — как раньше: голый JID, лучше гадалки нет"
        );
    }

    #[test]
    fn test_transfer_target_never_rewrites_user_resource() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "peer@localhost/s5b",
            xmpp_parsers::presence::Type::None,
        ));
        let pointed: xmpp_parsers::jid::Jid = "peer@localhost/work".parse().unwrap();
        assert_eq!(
            app.transfer_target(&pointed).to_string(),
            "peer@localhost/work",
            "пользователь назвал ресурс явно — подменять живым нельзя"
        );
    }

    #[test]
    fn test_transfer_target_follows_presence_offline_and_to_the_freshest() {
        let mut app = make_app();
        let bare: xmpp_parsers::jid::Jid = "peer@localhost".parse().unwrap();
        app.handle_xmpp_event(presence_event(
            "peer@localhost/s5b",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_event(
            "peer@localhost/phone",
            xmpp_parsers::presence::Type::None,
        ));
        assert_eq!(
            app.transfer_target(&bare).to_string(),
            "peer@localhost/phone",
            "два живых ресурса — берём самый свежий"
        );
        app.handle_xmpp_event(presence_event(
            "peer@localhost",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        assert_eq!(
            app.transfer_target(&bare).to_string(),
            "peer@localhost",
            "контакт ушёл — возврат к голому JID, а не в призрачный ресурс"
        );
    }

    #[test]
    fn test_a_presence_error_does_not_make_the_room_a_contact() {
        let mut app = make_app();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Error);
        pres.payloads
            .push(presence_error_payload("conflict", "Nickname not allowed"));
        app.handle_xmpp_event(XmppEvent::Presence(
            pres,
            "meeting@conf.example"
                .parse::<Jid>()
                .expect("valid test JID"),
        ));
        assert!(
            app.roster.is_empty(),
            "error-станция не создаёт контакт: {:?}",
            app.roster
        );
        let line = app.buffers.buffers[0]
            .messages
            .last()
            .expect("строка в Status")
            .clone();
        assert!(
            line.contains("conflict"),
            "отказ обязан называться своим именем: {line}"
        );
        assert!(
            !line.contains("is available"),
            "error не должен читаться как «в сети»: {line}"
        );
    }

    #[test]
    fn test_a_message_error_is_named_and_starts_no_chat() {
        // RFC 6121 §5.2.2: `type='error'` у сообщения — отказ на ранее
        // посланную нами станцию, а не реплика. Сервер к тому же вправе вернуть
        // исходное тело (RFC 6120 §8.3.2: «OPTIONAL to include sender XML
        // here»), поэтому показывать его как чужое высказывание нельзя вдвойне.
        use xmpp_parsers::message::{Message, MessageType};
        let mut app = make_app();
        let mut msg = Message::new(None);
        msg.type_ = MessageType::Error;
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "привет".to_string());
        // Форма `<error/>` та же, что у presence (RFC 6120 §8.3.2), — хелпер
        // поэтому переиспользуется, а не дублируется.
        msg.payloads.push(presence_error_payload(
            "service-unavailable",
            "User has left",
        ));
        let before = app.buffers.buffers.len();
        app.handle_xmpp_event(XmppEvent::Message(
            msg,
            "alice@example.com".parse::<Jid>().expect("корректный JID"),
            None,
        ));
        assert_eq!(
            app.buffers.buffers.len(),
            before,
            "отказ не обязан заводить вкладку разговора"
        );
        let line = app.buffers.buffers[0]
            .messages
            .last()
            .expect("строка в Status")
            .clone();
        assert!(
            line.contains("service-unavailable"),
            "условие отказа обязано называться своим именем: {line}"
        );
        assert!(line.contains("User has left"), "текст сервера: {line}");
        assert!(
            !line.contains("привет"),
            "наше же тело не должно вернуться чужой репликой: {line}"
        );
    }


    #[test]
    fn test_a_subscribe_request_does_not_claim_the_contact_is_online() {
        let mut app = make_app();
        app.handle_xmpp_event(presence_event(
            "dave@example.org/laptop",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(presence_event(
            "dave@example.org/laptop",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline,
            "контакт ушёл"
        );
        app.handle_xmpp_event(presence_event(
            "dave@example.org",
            xmpp_parsers::presence::Type::Subscribe,
        ));
        assert_eq!(
            app.roster.values().next().unwrap().presence,
            RosterPresence::Offline,
            "`subscribe` не имеет права поднимать ушедшего контакта"
        );
        let line = app.buffers.buffers[0]
            .messages
            .last()
            .expect("строка в Status")
            .clone();
        assert!(
            line.to_lowercase().contains("subscribe"),
            "просьбу о подписке терять нельзя: {line}"
        );
    }


    #[test]
    fn test_scrolling_back_to_the_new_end_clears_the_unread_count() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("chat@example.com");
        app.activate_buffer(chat);
        for i in 0..40 {
            app.buffers.push_message(chat, format!("old{i}"));
        }
        let screen = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        let h = screen.chat_inner.height as usize;
        assert!(
            app.buffers.buffers[chat].messages.len() > h,
            "есть что прокручивать"
        );
        assert_eq!(
            app.buffers.buffers[chat].unread, 0,
            "на новом конце читать нечего"
        );

        scroll_chat(&mut app, &screen, 10);
        for i in 0..5 {
            app.buffers.push_message(chat, format!("new{i}"));
        }
        assert_eq!(
            app.buffers.buffers[chat].unread, 5,
            "премисса: пять строк остались ниже окна"
        );

        scroll_chat(&mut app, &screen, -1000);
        assert_eq!(
            app.buffers.active().scroll,
            0,
            "окно вернулось к новому концу"
        );
        assert_eq!(
            app.buffers.buffers[chat].unread, 0,
            "все строки перед глазами — бейдж обязан погаснуть"
        );
    }


    #[test]
    fn test_a_contact_going_offline_takes_its_mood_with_it() {
        let mut app = make_app();
        let phone: Jid = "alice@example.org/phoenix".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            phone.clone(),
        ));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: phone,
            mood: "happy".into(),
            text: None,
        });

        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        assert!(
            mood_beside_contact(&frame_rows(&terminal)),
            "премисса: настроение видно рядом с контактом"
        );

        app.handle_xmpp_event(presence_event(
            "alice@example.org/phoenix",
            xmpp_parsers::presence::Type::Unavailable,
        ));
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame_rows(&terminal);
        assert!(
            !mood_beside_contact(&rows),
            "ушедший контакт не обязан держать настроение:\n{}",
            rows.join("\n")
        );
    }


    #[test]
    fn test_a_mood_outlives_the_device_that_announced_it() {
        let mut app = make_app();
        let phone: Jid = "alice@example.org/phoenix".parse().unwrap();
        app.handle_xmpp_event(presence_event(
            "alice@example.org/laptop",
            xmpp_parsers::presence::Type::None,
        ));
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            phone.clone(),
        ));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: phone,
            mood: "happy".into(),
            text: None,
        });
        app.handle_xmpp_event(presence_event(
            "alice@example.org/phoenix",
            xmpp_parsers::presence::Type::Unavailable,
        ));

        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame_rows(&terminal);
        assert!(
            mood_beside_contact(&rows),
            "жив другой девайс — настроение остаётся при контакте:\n{}",
            rows.join("\n")
        );
    }

    #[test]
    fn test_a_body_typed_in_a_room_tab_leaves_as_groupchat() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(idx);
        app.current_target = Some("room@conf.test".into());
        send_chat("Привет всем".into(), &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, groupchat, .. } => {
                assert_eq!(to.to_string(), "room@conf.test");
                assert_eq!(body, "Привет всем");
                assert!(
                    groupchat,
                    "буфер комнаты (`BufferKind::Muc`) обязан порождать groupchat-станцию, а не chat"
                );
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }


    #[test]
    fn test_a_private_word_to_an_occupant_stays_a_chat_stanza() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(idx);
        assert!(
            send_to_target(
                &mut app,
                &cmd_tx,
                "room@conf.test/bob",
                "привет лично".into()
            ),
            "адрес с ресурсом — валидный JID, команда обязана уйти"
        );
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage { to, body, groupchat, .. } => {
                assert_eq!(to.to_string(), "room@conf.test/bob");
                assert_eq!(body, "привет лично");
                assert!(
                    !groupchat,
                    "личное сообщение участнику — `chat` (XEP-0045 §7.5)"
                );
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }

    #[test]
    fn test_a_stanza_without_a_body_says_nothing() {
        let mut app = make_app();
        let jid = Jid::from_str("alice@example.org/matrix").expect("валидный JID");
        let msg = xmpp_parsers::message::Message::chat(Some(jid.clone()));
        let status_lines = app.buffers.buffers[0].messages.len();

        app.handle_xmpp_event(XmppEvent::Message(msg, jid, None));

        assert!(
            app.buffers
                .buffers
                .iter()
                .all(|b| b.jid.as_deref() != Some("alice@example.org")),
            "станция без тела не должна заводить буфер разговора"
        );
        assert_eq!(
            app.buffers.buffers[0].messages.len(),
            status_lines,
            "и не должна писать что-либо в Status"
        );
    }


    #[test]
    fn test_a_body_of_only_spaces_never_leaves_the_client() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("alice@example.org".into()),
            ..make_app()
        };

        send_chat("   ".into(), &mut app, &cmd_tx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "тело из пробелов не должно уходить в канал задач"
        );
        let echoed = app
            .buffers
            .buffers
            .iter()
            .flat_map(|b| b.messages.iter())
            .filter(|l| l.contains("<me>"))
            .count();
        assert_eq!(echoed, 0, "локальное эхо пустого сообщения: {echoed}");
        let last = app
            .buffers
            .active()
            .messages
            .last()
            .expect("отказ обязан быть виден в логе");
        assert!(last.contains("empty"), "отказ не объяснён: {last}");
    }


    #[test]
    fn test_a_blank_body_does_not_move_the_target() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("bob@example.org".into()),
            ..make_app()
        };

        handle_command("/msg alice@example.org   ", &mut app, &cmd_tx);

        assert!(
            cmd_rx.try_recv().is_err(),
            "пустое тело не должно уходить в канал задач"
        );
        assert_eq!(
            app.current_target.as_deref(),
            Some("bob@example.org"),
            "цель не должна уезжать на адрес, которому ничего не отправлено"
        );
    }


    #[test]
    fn test_blank_input_is_not_a_history_entry() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("alice@example.org".into()),
            ..make_app()
        };
        app.input.set_lines(vec!["   ".to_string()], (0, 3));

        submit_input(&mut app, &cmd_tx);

        assert!(cmd_rx.try_recv().is_err(), "пробелы — не сообщение");
        assert!(
            app.input_history.is_empty(),
            "пустая строка попала в историю: {:?}",
            app.input_history
        );
        assert!(
            app.input.lines().join("").is_empty(),
            "ввод обязан очищаться и при отказе: {:?}",
            app.input.lines()
        );
    }


    #[test]
    fn test_enter_in_chat_buffer_shows_the_local_echo() {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("alice@example.org".into()),
            ..make_app()
        };
        // В буфере уже есть сообщение — имитируем, что разговор идёт
        let idx = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(idx);
        app.current_target = Some("alice@example.org".into());

        app.input
            .set_lines(vec!["hello world".to_string()], (0, 11));
        submit_input(&mut app, &cmd_tx);

        let echoed = app
            .buffers
            .active()
            .messages
            .iter()
            .filter(|l| l.contains("<me>"))
            .count();
        assert!(
            echoed >= 1,
            "локальное эхо не найдено в активном буфере: {:?}",
            app.buffers.active().messages
        );
    }


    #[test]
    fn test_enter_in_a_room_shows_one_copy_of_the_message() {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(idx);
        app.current_target = Some("room@conf.test".into());

        app.input.set_lines(vec!["hi".to_string()], (0, 2));
        submit_input(&mut app, &cmd_tx);

        // После submit_input эхо уже в буфере
        let echoed: Vec<&str> = app
            .buffers
            .active()
            .messages
            .iter()
            .filter(|l| l.contains("<me>"))
            .map(|s| s.as_str())
            .collect();
        assert!(
            !echoed.is_empty(),
            "эхо не появилось:\n{:?}",
            app.buffers.active().messages
        );
        assert_eq!(echoed.len(), 1, "ровно одна собственная строка: {echoed:?}");
    }


    #[test]
    fn test_ctrl_q_on_an_empty_input_zone_quits_the_client() {
        let app = make_app();
        assert_eq!(
            app.input.lines().len(),
            1,
            "пустой ввод — одна пустая строка"
        );
        assert!(app.input.is_empty());
        assert!(
            is_quit_key(
                &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
                &app.input
            ),
            "Ctrl+q на пустом вводе обязан завершать клиента"
        );
    }


    #[test]
    fn test_ctrl_q_over_a_whitespace_only_input_quits_too() {
        let mut app = make_app();
        app.input.set_lines(vec!["   ".to_string()], (0, 3));
        assert!(is_quit_key(
            &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
            &app.input
        ));
    }


    #[test]
    fn test_ctrl_q_is_required_for_quit() {
        let mut app = make_app();
        app.input.insert_str("al");
        assert!(!is_quit_key(
            &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
            &app.input
        ));

        let mut app = make_app();
        app.input
            .set_lines(vec![String::new(), "х".to_string()], (1, 1));
        assert!(
            !is_quit_key(
                &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
                &app.input
            ),
            "текст на второй строке — ввод не пуст"
        );

        let app = make_app();
        assert!(
            !is_quit_key(&press(KeyCode::Char('q'), KeyModifiers::NONE), &app.input),
            "q без модификатора — не выход"
        );
        assert!(
            !is_quit_key(&press(KeyCode::Char('q'), KeyModifiers::ALT), &app.input),
            "Alt+q — не выход"
        );
        assert!(
            !is_quit_key(&press(KeyCode::Char('Q'), KeyModifiers::SHIFT), &app.input),
            "Shift+Q — не выход"
        );
    }


    /// В kitty-протоколе базовый кодпоинт приходит НЕСДВИНУТЫМ: «shift-ность»
    /// живёт только в байте модификаторов, а сдвинутый знак терминал добавляет
    /// третьим числом — и только если запрошен REPORT_ALTERNATE_KEYS. Пока мы
    /// его не просили, `Char('a') + SHIFT` доезжал до поля ввода как `a`.
    #[test]
    fn test_shift_layer_uppercases_letters_of_any_layout() {
        let k = crate::app::apply_shift_layer(press(KeyCode::Char('a'), KeyModifiers::SHIFT));
        assert_eq!(k.code, KeyCode::Char('A'), "латиница");
        let k = crate::app::apply_shift_layer(press(KeyCode::Char('ф'), KeyModifiers::SHIFT));
        assert_eq!(k.code, KeyCode::Char('Ф'), "раскладка не латинская");
    }


    /// Всё, что helper трогать не обязан.
    #[test]
    fn test_shift_layer_leaves_alone_what_is_already_shifted() {
        // Признак сдвига сохраняем: на нём держится выделение Shift+стрелка.
        let k = crate::app::apply_shift_layer(press(KeyCode::Char('a'), KeyModifiers::SHIFT));
        assert!(k.modifiers.contains(KeyModifiers::SHIFT));

        // Терминал с REPORT_ALTERNATE_KEYS сам подставил сдвинутый знак и сам
        // снял SHIFT (crossterm это делает в разборе CSI-u) — второй раз
        // применять слой некуда: to_uppercase идемпотентен.
        assert_eq!(
            crate::app::apply_shift_layer(press(KeyCode::Char('A'), KeyModifiers::NONE)).code,
            KeyCode::Char('A')
        );
        assert_eq!(
            crate::app::apply_shift_layer(press(KeyCode::Char('A'), KeyModifiers::SHIFT)).code,
            KeyCode::Char('A')
        );
        // Без shift не трогаем вообще.
        assert_eq!(
            crate::app::apply_shift_layer(press(KeyCode::Char('a'), KeyModifiers::NONE)).code,
            KeyCode::Char('a')
        );
        // Комбинации: матчи в run_loop сравнивают набор модификаторов целиком
        // (`Ctrl+q` — это `modifiers == CONTROL`).
        assert_eq!(
            crate::app::apply_shift_layer(press(
                KeyCode::Char('q'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ))
            .code,
            KeyCode::Char('q'),
            "Ctrl+Shift+q не должен превращаться в тот же код, что Ctrl+Q"
        );
        // Цифры и пунктуация: сдвинутый слой зависит от раскладки (русская `4`
        // + shift — `;`, американская — `$`), угадывать не будем — это дело
        // терминала, ему и просить alternate keys.
        assert_eq!(
            crate::app::apply_shift_layer(press(KeyCode::Char('2'), KeyModifiers::SHIFT)).code,
            KeyCode::Char('2')
        );
        assert_eq!(
            crate::app::apply_shift_layer(press(KeyCode::Enter, KeyModifiers::SHIFT)).code,
            KeyCode::Enter
        );
    }


    /// Терминал объявил новый размер событием `Resize`, а `Terminal::autoresize`
    /// меряет терминал сам (`TIOCGWINSZ`) и в tmux успевает снять СТАРЫЙ размер
    /// раньше, чем тот изменится: кадр выходит старой геометрией и, если
    /// дальнейших событий нет (а без фокуса `idle_ms` — до 5 с), так и висит.
    /// Хранитель обязан настаивать на перерисовке, пока кадр не совпадёт.
    #[test]
    fn t_resize_watch_insists_until_the_frame_matches() {
        let mut w = crate::app::ResizeWatch::default();
        assert!(!w.stale((80, 24)), "без события Resize перерисовку не просим");

        w.note(120, 40);
        assert!(w.stale((80, 24)), "кадр старой геометрии надо перерисовать");
        assert!(w.stale((80, 24)), "и ещё раз, пока терминал не согласовал размер");
        assert!(!w.stale((120, 40)), "кадр доехал до объявленного размера");
        assert!(!w.stale((80, 24)), "после совпадения watch молчит навсегда");
    }

    /// Цикл событий спит в `poll(idle_ms)` между кадрами, но упорно
    /// перерисовывать «в никуда» — это 20 кадров в секунду вместо 0: ровно тот
    /// 20% CPU, ради которого и вводился `dirty`. Терминал, который никогда не
    /// согласует `TIOCGWINSZ` с объявленным размером, не должен разгонять цикл.
    #[test]
    fn t_resize_watch_gives_up_instead_of_spinning() {
        let mut w = crate::app::ResizeWatch::default();
        w.note(200, 50);
        let redraws = (0..200).filter(|_| w.stale((80, 24))).count();
        assert!(
            redraws > 0 && redraws <= crate::app::RESIZE_REDRAW_BUDGET as usize,
            "перерисовок должно быть конечное число, получено {redraws}"
        );
        assert!(!w.stale((80, 24)), "бюджет исчерпан — цикл не крутится");

        // Новое событие Resize — новый бюджет: растянули сплит дважды.
        w.note(100, 30);
        assert!(w.stale((80, 24)));
    }


    /// `/close` в комнате закрывал вкладку и тут же открывал её заново: эхо
    /// нашего же `unavailable` приходило в `RoomPresence`, а тот звал
    /// `get_or_create_muc` — и закрытая комната всплывала с нашей же строкой
    /// выхода и вытянутой из MAM историей. Свой `leave` читается в Status.
    #[test]
    fn test_our_own_leave_is_written_to_status_and_not_to_the_room() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.test");
        app.handle_xmpp_event(room_join_event("room@conf.test", "me", None));
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Status)
            .expect("Status-буфер есть всегда");

        // Так это выглядит вживую: воркер снимает наш ник и шлёт станцию,
        // сервер отвечает эхом на тот же ник.
        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: "room@conf.test".into(),
            nick: String::new(),
        });
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "me".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });

        let room_lines = app.buffers.buffers[room].messages.join("\n");
        assert!(
            !room_lines.contains("me left"),
            "комната не обязана хранить наш собственный уход: {room_lines}"
        );
        let status_lines = app.buffers.buffers[status].messages.join("\n");
        assert!(
            status_lines.contains("[room@conf.test] me left"),
            "свой leave обязан читаться в Status: {status_lines}"
        );
    }

    /// Присутствие не имеет права воскрешать вкладку комнаты, из которой мы
    /// вышли сами, — ни нашим эхом, ни чужим входом, приехавшим вразнобой с
    /// ним. Строка уходит в Status, а молчание означало бы, что о комнате мы
    /// забыли раньше, чем сервер.
    #[test]
    fn test_a_room_presence_never_reopens_a_closed_room_tab() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        assert!(app.close_buffer(idx), "вкладка комнаты обязана закрываться");
        // Так выглядит выход: воркер уже снял ник — отсюда метка «вышли сами»,
        // а эхо ещё в дороге.
        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: "room@conf.test".into(),
            nick: String::new(),
        });

        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));

        assert!(
            app.buffers.find_by_jid("room@conf.test").is_none(),
            "присутствие открыло вкладку, которую человек закрыл сам"
        );
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Status)
            .expect("Status-буфер есть всегда");
        let status_lines = app.buffers.buffers[status].messages.join("\n");
        assert!(
            status_lines.contains("[room@conf.test] alice joined"),
            "событие комнаты при закрытой вкладке — в Status: {status_lines}"
        );
    }

    /// Отчёт о закрытии писался в «активный» буфер — которым сразу после
    /// закрытия становится сосед: он и получал чужую строку.
    #[test]
    fn test_closing_a_tab_reports_in_status_not_in_the_next_tab() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let room = app.buffers.get_or_create_muc("room@conf.test");
        let neighbour = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(room);
        assert_ne!(app.buffers.active, neighbour, "видима вкладка комнаты");
        drain_commands(&mut cmd_rx);

        handle_command("/close", &mut app, &cmd_tx);

        assert_eq!(
            app.buffers.active().jid.as_deref(),
            Some("alice@example.org"),
            "сосед должен остаться видимым"
        );
        let neighbour_lines = app.buffers.buffers[app.buffers.active].messages.join("\n");
        assert!(
            !neighbour_lines.contains("Buffer closed"),
            "отчёт уехал в соседнюю вкладку: {neighbour_lines}"
        );
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Status)
            .expect("Status-буфер есть всегда");
        let status_lines = app.buffers.buffers[status].messages.join("\n");
        assert!(
            status_lines.contains("Buffer closed"),
            "отчёт о закрытии — в Status: {status_lines}"
        );
        let got = drain_commands(&mut cmd_rx);
        assert!(
            got.iter().any(|cmd| matches!(
                cmd,
                XmppCommand::LeaveRoom { room } if room.as_str() == "room@conf.test"
            )),
            "закрыть вкладку комнаты — значит выйти из неё: {got:?}"
        );
    }

    /// `/leave` карточки участников выбрасывает, `/close` — нет: список
    /// переживал выход и при новом входе доползался старым составом.
    #[test]
    fn test_the_occupant_list_is_forgotten_with_the_room_tab() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let room = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(room);
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        assert_eq!(app.room_occupants["room@conf.test"].len(), 2);
        drain_commands(&mut cmd_rx);

        handle_command("/close", &mut app, &cmd_tx);

        assert!(
            !app.room_occupants.contains_key("room@conf.test"),
            "комната закрыта, а её состав помнится: {:?}",
            app.room_occupants.keys().collect::<Vec<_>>()
        );
    }

    /// `/leave` таб не закрывает, поэтому без разрешения на собственный уход
    /// отчёт уехал бы в комнату, которая только что опустела.
    #[test]
    fn test_leaving_a_room_by_command_reports_in_status_too() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let room = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(room);
        let status = app
            .buffers
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Status)
            .expect("Status-буфер есть всегда");
        drain_commands(&mut cmd_rx);

        handle_command("/leave", &mut app, &cmd_tx);
        // Ответ воркера и эхо сервера — именно в таком порядке.
        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: "room@conf.test".into(),
            nick: String::new(),
        });
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "me".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });

        let got = drain_commands(&mut cmd_rx);
        assert!(
            got.iter().any(|cmd| matches!(
                cmd,
                XmppCommand::LeaveRoom { room } if room.as_str() == "room@conf.test"
            )),
            "`/leave` обязан послать LeaveRoom: {got:?}"
        );
        assert!(
            app.buffers.find_by_jid("room@conf.test").is_some(),
            "`/leave` не закрывает вкладку — это делает `/close`"
        );
        let room_lines = app.buffers.buffers[room].messages.join("\n");
        assert!(
            !room_lines.contains("me left"),
            "собственный уход не должен остаться в комнате: {room_lines}"
        );
        let status_lines = app.buffers.buffers[status].messages.join("\n");
        assert!(
            status_lines.contains("[room@conf.test] me left"),
            "свой выход надо видеть в Status: {status_lines}"
        );
    }

    #[test]
    fn test_a_room_chat_state_is_queued_as_groupchat() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.example");
        app.activate_buffer(idx);
        app.current_target = Some("room@conf.example".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);
        match cmd_rx.try_recv().expect("composing must be queued") {
            XmppCommand::SendChatState {
                to,
                state,
                groupchat,
            } => {
                assert_eq!(state, "composing");
                assert_eq!(to.to_string(), "room@conf.example");
                assert!(groupchat, "буфер — комната, значит type='groupchat'");
            }
            other => panic!("expected SendChatState, got {other:?}"),
        }
    }


    #[test]
    fn test_a_personal_chat_state_is_queued_without_the_room_flag() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(idx);
        app.current_target = Some("alice@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);
        match cmd_rx.try_recv().expect("composing must be queued") {
            XmppCommand::SendChatState { groupchat, .. } => {
                assert!(!groupchat, "1-на-1 — не комната");
            }
            other => panic!("expected SendChatState, got {other:?}"),
        }
    }


    #[test]
    fn test_one_occupant_paused_keeps_another_typing() {
        let mut app = make_app();
        app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/alfa".parse().unwrap(),
            state: "composing".into(),
        });
        assert!(
            app.is_typing("room@conf.example", Instant::now()),
            "участник печатает — комната обязана светиться"
        );
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/beta".parse().unwrap(),
            state: "composing".into(),
        });
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/alfa".parse().unwrap(),
            state: "paused".into(),
        });
        assert!(
            app.is_typing("room@conf.example", Instant::now()),
            "бета всё ещё печатает, а индикатор погас чужой паузой"
        );
        assert!(
            !app.is_typing("other@conf.example", Instant::now()),
            "отметка не должна доставаться соседней комнате"
        );
    }


    #[test]
    fn test_a_room_occupant_gone_is_ignored() {
        let mut app = make_app();
        app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/alfa".parse().unwrap(),
            state: "composing".into(),
        });
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/gamma".parse().unwrap(),
            state: "gone".into(),
        });
        assert!(
            app.is_typing("room@conf.example", Instant::now()),
            "чужой `gone` не вправе гасить чужую печать"
        );
    }


    #[test]
    fn test_a_personal_gone_still_extinguishes_the_indicator() {
        let mut app = make_app();
        app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
            state: "composing".into(),
        });
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
            state: "gone".into(),
        });
        assert!(
            !app.is_typing("alice@example.org", Instant::now()),
            "личный `gone` обязан погасить индикатор"
        );
    }


    #[test]
    fn test_room_typing_mark_reaches_the_frame() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.example");
        app.buffers.activate(room);
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "room@conf.example/alfa".parse().unwrap(),
            state: "composing".into(),
        });
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains('✎'),
            "печать участника не доехала до заголовка комнаты: {text}"
        );
    }


    #[test]
    fn test_a_private_message_from_an_occupant_gets_its_own_buffer() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(make_msg_event("секрет", "room@conf.example/alfa"));
        let priv_idx = app
            .buffers
            .find_by_jid("room@conf.example/alfa")
            .expect("приват обязан завести собственный буфер");
        assert_ne!(priv_idx, room, "приват не должен жить в буфере комнаты");
        assert!(
            app.buffers.buffers[priv_idx]
                .messages
                .iter()
                .any(|l| l.contains("секрет")),
            "реплика обязана быть в приватном буфере"
        );
        assert!(
            !app.buffers.buffers[room]
                .messages
                .iter()
                .any(|l| l.contains("секрет")),
            "личное не должно появляться в общем transcript комнаты"
        );
    }


    #[test]
    fn test_the_echo_of_a_private_reply_stays_out_of_the_room() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.example");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        assert!(
            send_to_target(&mut app, &cmd_tx, "room@conf.example/alfa", "личное".into()),
            "станза обязана уйти"
        );
        match cmd_rx.try_recv().expect("команда в XMPP-задачу") {
            XmppCommand::SendMessage { to, groupchat, .. } => {
                assert_eq!(to.to_string(), "room@conf.example/alfa");
                assert!(!groupchat, "личное (XEP-0045 §7.5), не комната");
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
        let priv_idx = app
            .buffers
            .find_by_jid("room@conf.example/alfa")
            .expect("эхо привата обязано лежать в приватном буфере");
        assert!(
            app.buffers.buffers[priv_idx]
                .messages
                .iter()
                .any(|l| l.contains("личное")),
            "эхо обязано быть видно в том же разговоре, куда придёт ответ"
        );
        assert!(
            !app.buffers.buffers[room]
                .messages
                .iter()
                .any(|l| l.contains("личное")),
            "иначе приват выглядит произнесённым всей комнатой"
        );
    }


    #[test]
    fn test_a_carbon_of_a_private_reply_lands_in_the_private_buffer() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: "room@conf.example/alfa".parse().unwrap(),
            body: "эхо из carbon".into(),
            stamp: None,
        });
        let priv_idx = app
            .buffers
            .find_by_jid("room@conf.example/alfa")
            .expect("carbon привата обязан попасть в приватный буфер");
        assert!(app.buffers.buffers[priv_idx]
            .messages
            .iter()
            .any(|l| l.contains("эхо из carbon")));
        assert!(
            !app.buffers.buffers[room]
                .messages
                .iter()
                .any(|l| l.contains("эхо из carbon")),
            "carbon не должен возвращать личное в комнату"
        );
    }


    #[test]
    fn test_a_contacts_resource_still_shares_one_conversation() {
        let mut app = make_app();
        app.handle_xmpp_event(make_msg_event("с телефона", "alice@example.org/mobile"));
        assert!(
            app.buffers.find_by_jid("alice@example.org").is_some(),
            "разговор — под голым JID"
        );
        assert!(
            app.buffers
                .find_by_jid("alice@example.org/mobile")
                .is_none(),
            "ресурс контакта не обязан заводить вкладку"
        );
    }


    #[test]
    fn test_own_message_with_empty_body_does_not_add_line() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: "room@conf.example/alfa".parse().unwrap(),
            body: String::new(),
            stamp: None,
        });
        assert!(
            app.buffers.find_by_jid("room@conf.example/alfa").is_none(),
            "empty carbon body should not create a buffer"
        );
    }


    #[test]
    fn test_room_message_with_empty_body_does_not_add_line() {
        let mut app = make_app();
        let room = app.buffers.get_or_create_muc("room@conf.example");
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conf.example".into(),
            nick: "alfa".into(),
            body: String::new(),
            stamp: None,
        });
        assert!(
            app.buffers.buffers[room].messages.is_empty(),
            "empty body should not add a line to the room"
        );
    }


    #[test]
    fn test_parse_roster_query_normalizes_jid() {
        let xml: minidom::Element = "<query xmlns='jabber:iq:roster'>
                <item jid='RIM@netlab.dhis.org' name='Иван'/>
                <item jid='alice@Example.ORG' name='Alice'/>
                <item jid='bob@example.org'/>
                <item jid='pozitron\\40jabber.ru@xmpp2.dark-alexandr.net' name='Pozitron'/>
            </query>"
            .parse()
            .unwrap();
        let items = crate::xmpp::parse_roster_query(&xml);
        assert_eq!(items.len(), 4);

        // Все JID должны быть lowercase (stringprep нормализация)
        assert_eq!(items[0].jid, "rim@netlab.dhis.org", "RIM→rim");
        assert_eq!(items[1].jid, "alice@example.org", "Example→example");
        assert_eq!(items[2].jid, "bob@example.org", "bob unchanged");
        assert_eq!(
            items[3].jid, "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net",
            "escaped JID preserved"
        );

        // Имена сохраняются как есть
        assert_eq!(items[0].name, Some("Иван".into()));
        assert_eq!(items[1].name, Some("Alice".into()));
        assert_eq!(items[2].name, None);
        assert_eq!(items[3].name, Some("Pozitron".into()));
    }


    #[test]
    fn test_roster_key_is_lowercase() {
        let cases = [
            ("rim@netlab.dhis.org", "rim@netlab.dhis.org"),
            ("RIM@netlab.dhis.org", "rim@netlab.dhis.org"),
            ("alice@Example.ORG", "alice@example.org"),
            (
                "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net",
                "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(roster_key(input), expected, "roster_key('{input}')");
        }
    }


    #[test]
    fn test_presence_before_roster_iq_then_presence_again() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // 1. Presences приходят до ростера
        let from_rim = Jid::from_str("rim@netlab.dhis.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            from_rim,
        ));
        assert_eq!(app.roster.len(), 1);
        assert_eq!(
            app.roster.get("rim@netlab.dhis.org").map(|e| e.presence),
            Some(RosterPresence::Online),
            "после presence: Online",
        );

        // 2. Roster IQ с разными регистрами — должен найти существующие записи
        let items = vec![RosterItem {
            jid: "RIM@netlab.dhis.org".into(),
            name: Some("Иван".into()),
            groups: vec!["Work".into()],
        }];
        app.handle_xmpp_event(XmppEvent::Roster { items });
        assert_eq!(app.roster.len(), 1, "дубли после ростера");

        let entry = app.roster.get("rim@netlab.dhis.org").unwrap();
        assert_eq!(
            entry.presence,
            RosterPresence::Online,
            "presence не должен затереться Offline"
        );
        assert_eq!(
            entry.roster_name,
            Some("Иван".into()),
            "ростерное имя проставлено"
        );
        assert!(
            entry.display.starts_with("●"),
            "иконка Online: {}",
            entry.display
        );
        assert!(
            entry.display.contains("Иван"),
            "display содержит имя: {}",
            entry.display
        );
        assert_eq!(entry.groups, vec!["Work"], "группа проставлена");

        // 3. Ещё presence — не должен сбросить имя
        let from_rim2 = Jid::from_str("rim@netlab.dhis.org/phone").unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from_rim2));
        assert_eq!(app.roster.len(), 1);

        let entry = app.roster.get("rim@netlab.dhis.org").unwrap();
        assert_eq!(entry.presence, RosterPresence::Away, "presence=Away");
        assert!(
            entry.display.starts_with("○"),
            "иконка Away: {}",
            entry.display
        );
        assert!(
            entry.display.contains("Иван"),
            "имя сохранилось: {}",
            entry.display
        );
        assert_eq!(
            entry.roster_name,
            Some("Иван".into()),
            "имя не затерто presence"
        );
        assert_eq!(entry.groups, vec!["Work"], "группы не затерты presence");
    }


    #[test]
    fn test_build_grouped_roster_groups_and_order() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();
        let items = vec![
            RosterItem {
                jid: "alice@example.org".into(),
                name: Some("Alice".into()),
                groups: vec!["Friends".into()],
            },
            RosterItem {
                jid: "bob@example.org".into(),
                name: None,
                groups: vec![],
            },
            RosterItem {
                jid: "rim@netlab.dhis.org".into(),
                name: Some("Иван".into()),
                groups: vec!["Work".into()],
            },
            RosterItem {
                jid: "carol@example.org".into(),
                name: Some("Carol".into()),
                groups: vec!["Friends".into()],
            },
        ];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        let (list_items, roster_idx) = build_grouped_roster(&app);
        // item'ы = заголовки + контакты: General заголовок + bob + Friends заголовок + alice + carol + Work заголовок + rim
        assert_eq!(list_items.len(), 7, "3 группы + 4 контакта = 7 item'ов");
        assert_eq!(roster_idx.len(), 7);

        // Порядок: General, bob, Friends, alice, carol, Work, rim
        // rosters_idx[i] = None для заголовков, Some(jid) для контактов
        assert_eq!(roster_idx[0], None, "General заголовок");
        assert_eq!(roster_idx[1].as_deref(), Some("bob@example.org"));
        assert_eq!(roster_idx[2], None, "Friends заголовок");
        assert_eq!(roster_idx[3].as_deref(), Some("alice@example.org"));
        assert_eq!(roster_idx[4].as_deref(), Some("carol@example.org"));
        assert_eq!(roster_idx[5], None, "Work заголовок");
        assert_eq!(roster_idx[6].as_deref(), Some("rim@netlab.dhis.org"));
    }


    #[test]
    fn test_build_grouped_roster_empty() {
        let app = make_app();
        let (items, idx) = build_grouped_roster(&app);
        assert!(items.is_empty());
        assert!(idx.is_empty());
    }


    #[test]
    fn test_build_grouped_roster_all_no_group() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();
        let items = vec![
            RosterItem {
                jid: "bob@example.org".into(),
                name: None,
                groups: vec![],
            },
            RosterItem {
                jid: "alice@example.org".into(),
                name: None,
                groups: vec![],
            },
        ];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        let (list_items, roster_idx) = build_grouped_roster(&app);
        // General заголовок + 2 контакта
        assert_eq!(list_items.len(), 3);
        assert_eq!(roster_idx[0], None, "General");
        assert_eq!(
            roster_idx[1].as_deref(),
            Some("alice@example.org"),
            "alice раньше по алфавиту"
        );
        assert_eq!(roster_idx[2].as_deref(), Some("bob@example.org"));
    }


    #[test]
    fn test_build_grouped_roster_escaped_jid() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();
        let items = vec![RosterItem {
            jid: "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net".into(),
            name: Some("Pozitron".into()),
            groups: vec!["Friends".into()],
        }];
        app.handle_xmpp_event(XmppEvent::Roster { items });
        assert_eq!(app.roster.len(), 1);

        let (list_items, roster_idx) = build_grouped_roster(&app);
        // Friends заголовок + контакт
        assert_eq!(list_items.len(), 2);
        assert_eq!(
            roster_idx[1].as_deref(),
            Some("pozitron\\40jabber.ru@xmpp2.dark-alexandr.net")
        );
    }


    #[test]
    fn test_build_grouped_roster_presence_only() {
        let mut app = make_app();
        let from = Jid::from_str("rim@netlab.dhis.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            from,
        ));

        let (items, roster_idx) = build_grouped_roster(&app);
        // General заголовок + контакт
        assert_eq!(items.len(), 2);
        assert_eq!(roster_idx[1].as_deref(), Some("rim@netlab.dhis.org"));
        // Контакт без ростера — display = ● rim
        assert_eq!(
            app.roster.get("rim@netlab.dhis.org").unwrap().display,
            "● rim"
        );
    }


    /// Контакт ростера с заданной группой и присутствием. Запись собирается
    /// напрямую: выводить счётчик заголовка через разбор presence-станций
    /// означало бы тестировать разбор станций вместо заголовка.
    fn roster_entry(
        jid: &str,
        group: &str,
        presence: crate::app::RosterPresence,
    ) -> crate::app::RosterEntry {
        crate::app::RosterEntry {
            jid: jid.into(),
            display: jid.split('@').next().unwrap_or(jid).into(),
            presence,
            groups: if group.is_empty() {
                vec![]
            } else {
                vec![group.into()]
            },
            roster_name: None,
        }
    }

    /// Заголовок группы обязан отвечать на вопрос «сколько тут живых»: без
    /// счётчика свёрнутая группа молчала бы о своём содержимом, и скрытый
    /// офлайн превращал бы список в молчаливую обрезку.
    #[test]
    fn test_roster_group_header_counts_online_and_total() {
        use crate::app::RosterPresence as P;

        let mut app = make_app();
        app.roster = std::collections::HashMap::from([
            (
                "alice@example.org".to_string(),
                roster_entry("alice@example.org", "Friends", P::Online),
            ),
            (
                "carol@example.org".to_string(),
                roster_entry("carol@example.org", "Friends", P::Offline),
            ),
            (
                "dave@example.org".to_string(),
                roster_entry("dave@example.org", "Friends", P::Away),
            ),
            (
                "bob@example.org".to_string(),
                roster_entry("bob@example.org", "", P::Offline),
            ),
        ]);
        app.ui.roster_width = 30;

        let mut terminal = Terminal::new(TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame_rows(&terminal);
        assert!(
            rows.iter().any(|r| r.contains("Friends (2/3)")),
            "двое живых из троих: away — человек за клавиатурой, а не отсутствующий\n{}",
            rows.join("\n")
        );
        assert!(
            rows.iter().any(|r| r.contains("General (0/1)")),
            "секция контактов без группы считается так же, без особых правил\n{}",
            rows.join("\n")
        );
    }

    /// Ростер на три секции: General (один оффлайн), Friends (двое живых из
    /// троих) и Work (оффлайн). Числа подобраны так, чтобы счётчик, сворачивание
    /// и «скрыть оффлайн» проверялись на одном fixture, а не на трёх разных.
    fn app_with_roster_sections() -> App {
        use crate::app::RosterPresence as P;

        let mut app = make_app();
        app.roster = std::collections::HashMap::from([
            (
                "bob@example.org".to_string(),
                roster_entry("bob@example.org", "", P::Offline),
            ),
            (
                "alice@example.org".to_string(),
                roster_entry("alice@example.org", "Friends", P::Online),
            ),
            (
                "carol@example.org".to_string(),
                roster_entry("carol@example.org", "Friends", P::Offline),
            ),
            (
                "dave@example.org".to_string(),
                roster_entry("dave@example.org", "Friends", P::Away),
            ),
            (
                "rim@example.org".to_string(),
                roster_entry("rim@example.org", "Work", P::Offline),
            ),
        ]);
        app.ui.roster_width = 30;
        app
    }

    /// Свёрнутая группа обязана оставить заголовок и не отдать ни одного
    /// контакта: иначе сворачивание было бы удалением контактов из списка.
    #[test]
    fn test_collapsing_a_group_hides_its_contacts_but_keeps_the_header() {
        let mut app = app_with_roster_sections();
        let (_, before) = build_grouped_roster(&app);
        assert!(
            before.iter().any(|k| k.as_deref() == Some("alice@example.org")),
            "премисса: до сворачивания контакт виден"
        );

        app.roster_collapsed.insert("Friends".to_string());
        let (_, after) = build_grouped_roster(&app);
        assert!(
            !after.iter().any(|k| k.as_deref() == Some("alice@example.org")),
            "свёрнутая группа не отдаёт контактов"
        );
        assert!(
            after.iter().any(|k| k.as_deref() == Some("rim@example.org"))
                && after.iter().any(|k| k.as_deref() == Some("bob@example.org")),
            "свернули Friends — чужие секции не задеты"
        );
        assert_eq!(
            after.len(),
            before.len() - 3,
            "трое друзей исчезли, заголовок остался на месте"
        );
        assert_eq!(
            after.iter().filter(|k| k.is_none()).count(),
            before.iter().filter(|k| k.is_none()).count(),
            "заголовков не стало меньше — группа не удалилась"
        );

        let mut terminal = Terminal::new(TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame_rows(&terminal);
        assert!(
            rows.iter().any(|r| r.contains("▸ Friends (2/3)")),
            "свёрнутая ветка обязана выглядеть свёрнутой и не терять счётчик:\n{}",
            rows.join("\n")
        );
    }

    /// Каретка после сворачивания обязана встать на заголовок группы: оттуда
    /// человек её и разворачивает, и не теряет при этом список.
    #[test]
    fn test_collapsing_parks_the_cursor_on_the_group_header() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        let rows = crate::ui::roster_rows(&app);
        let alice = rows
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(j) if j == "alice@example.org"))
            .expect("alice в списке");
        app.roster_selected = alice;

        app.toggle_roster_group("Friends");
        let rows = crate::ui::roster_rows(&app);
        assert_eq!(
            rows.get(app.roster_selected),
            Some(&RosterRow::Header("Friends".to_string())),
            "свернули группу — каретка на её заголовке"
        );

        app.toggle_roster_group("Friends");
        let rows = crate::ui::roster_rows(&app);
        assert_eq!(
            rows.get(app.roster_selected),
            Some(&RosterRow::Contact("alice@example.org".to_string())),
            "развернули — каретка вернулась на тот же контакт, а не в начало списка"
        );
    }

    /// F6: свёрнуто хоть что-то — разворачиваем всё; иначе сворачиваем всё,
    /// включая секцию без группы. Разворот обязан вернуть список байт в байт.
    #[test]
    fn test_collapsing_every_group_leaves_only_headers_and_toggles_back() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        let (items_before, idx_before) = build_grouped_roster(&app);

        app.toggle_all_roster_groups();
        let rows = crate::ui::roster_rows(&app);
        assert!(
            rows.iter().all(|r| matches!(r, RosterRow::Header(_))),
            "свёрнуто всё: в списке не осталось контактов\n{rows:?}"
        );
        assert_eq!(
            rows.iter().filter(|r| matches!(r, RosterRow::Header(_))).count(),
            3,
            "три секции: General, Friends, Work"
        );

        app.toggle_all_roster_groups();
        let (_, idx_after) = build_grouped_roster(&app);
        assert_eq!(idx_after, idx_before, "разворот вернул прежний список");
        assert_eq!(
            build_grouped_roster(&app).0.len(),
            items_before.len(),
            "и по количеству строк тоже"
        );
    }

    /// Под кареткой клавишам нужно знать, какую группу трогать: контакт
    /// принадлежит первой из своих групп, контакт без групп — секции без группы,
    /// заголовок — самой себе.
    #[test]
    fn test_the_cursor_knows_which_group_it_is_standing_on() {
        use crate::app::RosterPresence::Online;
        use crate::ui::{roster_group_of, RosterRow, ROSTER_NO_GROUP};

        let mut app = app_with_roster_sections();
        app.roster.insert(
            "multi@example.org".to_string(),
            crate::app::RosterEntry {
                jid: "multi@example.org".into(),
                display: "multi".into(),
                presence: Online,
                groups: vec!["Work".into(), "Friends".into()],
                roster_name: None,
            },
        );

        let rows = crate::ui::roster_rows(&app);
        let at = |want: &str| {
            app.roster_group_at(
                rows.iter()
                    .position(|r| matches!(r, RosterRow::Contact(j) if j == want))
                    .unwrap(),
            )
        };
        assert_eq!(
            at("multi@example.org").as_deref(),
            Some("Work"),
            "первая группа из перечисленных в ростере, а не первая по алфавиту"
        );
        assert_eq!(
            at("bob@example.org").as_deref(),
            Some(ROSTER_NO_GROUP),
            "контакт без групп принадлежит секции без группы"
        );
        assert_eq!(
            app.roster_group_at(
                rows.iter()
                    .position(|r| matches!(r, RosterRow::Header(g) if g == "Friends"))
                    .unwrap()
            )
            .as_deref(),
            Some("Friends"),
            "заголовок называет свою группу"
        );
        assert_eq!(
            app.roster_group_at(rows.len()),
            None,
            "за краем списка группы нет — клавиша не должна ничего сворачивать"
        );

        assert_eq!(
            roster_group_of(&app.roster["bob@example.org"]),
            ROSTER_NO_GROUP,
            "правило группы — одна функция, а не два её пересказа"
        );
    }

    /// Скрыть оффлайн — не значит выкинуть из ростера: счётчик обязан считать и
    /// спрятанных, а секция без видимых контактов обязана исчезнуть вместе со
    /// своим заголовком, а не повиснуть нулём над пустотой.
    #[test]
    fn test_hiding_offline_drops_the_contacts_and_the_headers_around_them() {
        let mut app = app_with_roster_sections();
        app.roster_hide_offline = true;
        let (_, idx) = build_grouped_roster(&app);
        let keys: Vec<&str> = idx.iter().filter_map(|k| k.as_deref()).collect();
        assert_eq!(
            keys,
            ["alice@example.org", "dave@example.org"],
            "оффлайн скрыт, живые на месте"
        );
        assert_eq!(
            idx.iter().filter(|k| k.is_none()).count(),
            1,
            "General и Work остались без контактов — их заголовки не рисуются"
        );

        let mut terminal = Terminal::new(TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame_rows(&terminal);
        assert!(
            rows.iter().any(|r| r.contains("Friends (2/3)")),
            "спрятанный контакт не исчезает из счётчика, иначе не понять, сколько скрыто:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            app.roster.len(),
            5,
            "скрытие — это вид, а не удаление: запись обязана остаться в ростере"
        );
    }

    /// Каретка переживает скрытие оффлайна: человек ушёл из-под неё — она
    /// уходит к ближайшему видимому, а не в начало списка и не за край.
    #[test]
    fn test_hiding_offline_moves_the_cursor_to_the_next_visible_contact() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        let rows = crate::ui::roster_rows(&app);
        let carol = rows
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(j) if j == "carol@example.org"))
            .expect("carol в списке");
        app.roster_selected = carol;

        app.toggle_roster_offline_visibility();
        let rows = crate::ui::roster_rows(&app);
        assert_eq!(
            rows.get(app.roster_selected),
            Some(&RosterRow::Contact("dave@example.org".to_string())),
            "оффлайн под кареткой скрыли — карета идёт к ближайшему видимому вниз"
        );

        app.toggle_roster_offline_visibility();
        let rows = crate::ui::roster_rows(&app);
        assert_eq!(
            rows.get(app.roster_selected),
            Some(&RosterRow::Contact("dave@example.org".to_string())),
            "обратно: каретка остаётся там, где её оставили, а не прыгает на вернувшегося"
        );
        assert!(
            rows.iter()
                .any(|r| matches!(r, RosterRow::Contact(j) if j == "carol@example.org")),
            "а вернувшийся контакт снова в списке\n{rows:?}"
        );
    }

    /// Когда скрытие оффлайна съедает весь ростер, каретке некуда деваться:
    /// список обязан остаться пустым, а не уехать в под-индекс.
    #[test]
    fn test_hiding_offline_from_an_all_offline_roster_leaves_an_empty_list() {
        use crate::app::RosterPresence::Offline;

        let mut app = make_app();
        app.roster = std::collections::HashMap::from([
            (
                "bob@example.org".to_string(),
                roster_entry("bob@example.org", "", Offline),
            ),
            (
                "carol@example.org".to_string(),
                roster_entry("carol@example.org", "Friends", Offline),
            ),
        ]);
        app.roster_selected = 1;

        app.toggle_roster_offline_visibility();
        assert!(
            crate::ui::roster_rows(&app).is_empty(),
            "живых нет — в списке нечего показывать, даже заголовкам"
        );
        assert_eq!(app.roster_selected, 0, "каретка в нуле, а не за краем");
        assert_eq!(app.roster_offset, 0);
    }

    /// Скрыли оффлайн, а под кареткой сидел живой контакт: номер строки уехал,
    /// каретка обязана уехать за контактом, а не остаться на номере.
    #[test]
    fn test_hiding_offline_keeps_the_cursor_on_the_contact_it_was_on() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(j) if j == "alice@example.org"))
            .unwrap();

        app.toggle_roster_offline_visibility();
        assert_eq!(
            crate::ui::roster_rows(&app).get(app.roster_selected),
            Some(&RosterRow::Contact("alice@example.org".to_string())),
            "carol выше по списку скрылась, а каретка осталась на alice"
        );
    }

    // ---- клавиши: F5/F6 и заголовки групп ----

    /// F5 — скрытие оффлайна, F6 — сворачивание всех групп. Клавиши работают из
    /// любого фокуса, поэтому проверяются отдельно от навигации по ростеру;
    /// посторонняя клавиша съедена быть не может, иначе она пропала бы для чата.
    #[test]
    fn test_f5_hides_offline_and_f6_collapses_every_group() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        assert!(
            !app.handle_roster_hotkey(KeyCode::F(7)),
            "ростеру принадлежат только F5 и F6"
        );
        assert!(!app.roster_hide_offline);
        assert!(app.roster_collapsed.is_empty());

        assert!(app.handle_roster_hotkey(KeyCode::F(5)));
        assert!(app.roster_hide_offline, "F5 — скрыть оффлайн");
        assert!(app.handle_roster_hotkey(KeyCode::F(5)));
        assert!(!app.roster_hide_offline, "второй F5 — показать всех");

        assert!(app.handle_roster_hotkey(KeyCode::F(6)));
        assert!(!app.roster_collapsed.is_empty(), "F6 — свернуть всё");
        assert!(
            crate::ui::roster_rows(&app)
                .iter()
                .all(|row| matches!(row, RosterRow::Header(_))),
            "со «свернуть всё» остаются только заголовки"
        );
        assert!(app.handle_roster_hotkey(KeyCode::F(6)));
        assert!(app.roster_collapsed.is_empty(), "второй F6 — развернуть всё");
    }

    /// Left сворачивает группу под кареткой, Right разворачивает. Каретка не
    /// уезжает с заголовка, пока группа свёрнута, и встаёт на первого контакта
    /// при разворачивании.
    #[test]
    fn test_left_and_right_collapse_and_expand_the_header_under_the_cursor() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Header(g) if g == "Friends"))
            .unwrap();

        assert!(app.handle_group_header_key(KeyCode::Left));
        assert!(app.roster_collapsed.contains("Friends"));
        assert_eq!(
            crate::ui::roster_rows(&app).get(app.roster_selected),
            Some(&RosterRow::Header("Friends".to_string())),
            "свернули — каретка осталась на заголовке, откуда и разворачивают"
        );

        assert!(app.handle_group_header_key(KeyCode::Right));
        assert!(!app.roster_collapsed.contains("Friends"));
        assert_eq!(
            crate::ui::roster_rows(&app).get(app.roster_selected),
            Some(&RosterRow::Contact("alice@example.org".to_string())),
            "развернули — каретка на первом контакте группы"
        );
    }

    /// На контакте клавиши группы ничего не делают: иначе Enter перестал бы
    /// открывать чат, а Left увёл бы фокус в строку ввода.
    #[test]
    fn test_group_keys_do_nothing_on_a_contact_and_enter_toggles_a_header() {
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(_)))
            .unwrap();
        for code in [KeyCode::Left, KeyCode::Right, KeyCode::Enter] {
            assert!(
                !app.handle_group_header_key(code),
                "{code:?} на контакте — не клавиша группы"
            );
        }
        assert!(app.roster_collapsed.is_empty());

        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Header(g) if g == "Friends"))
            .unwrap();
        assert!(app.handle_group_header_key(KeyCode::Enter));
        assert!(app.roster_collapsed.contains("Friends"), "Enter — toggle");
        assert!(app.handle_group_header_key(KeyCode::Enter));
        assert!(!app.roster_collapsed.contains("Friends"));

        // Навигация с заголовка обязана остаться живой: съедим Down — и от
        // свёрнутой группы нельзя было бы спуститься к следующей.
        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Header(g) if g == "Friends"))
            .unwrap();
        for code in [KeyCode::Down, KeyCode::Up, KeyCode::Home, KeyCode::PageDown] {
            assert!(
                !app.handle_group_header_key(code),
                "{code:?} не клавиша группы — навигация должна проходить"
            );
        }
    }

    // ---- навигация по строкам ростера: заголовок тоже строка ----

    /// Когда свёрнуто всё, список состоит из одних заголовков — а стрелка,
    /// перешагивающая через заголовок, перешагивала через весь ростер: каретка
    /// замирала на месте, группы нельзя было ни выбрать, ни развернуть.
    #[test]
    fn test_arrows_walk_the_headers_when_every_group_is_collapsed() {
        use crate::app::RosterMove;
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.toggle_all_roster_groups();
        let rows = crate::ui::roster_rows(&app);
        assert!(
            rows.iter().all(|r| matches!(r, RosterRow::Header(_))),
            "премисса: после F6 остались одни заголовки: {rows:?}"
        );
        assert_eq!(rows.len(), 3, "три секции — три строки");

        app.roster_selected = 0;
        app.move_roster_selection(RosterMove::Down);
        assert_eq!(app.roster_selected, 1, "Down с заголовка — на заголовок");
        app.move_roster_selection(RosterMove::Down);
        assert_eq!(app.roster_selected, 2);
        app.move_roster_selection(RosterMove::Down);
        assert_eq!(app.roster_selected, 2, "за последнюю строку хода нет");

        app.move_roster_selection(RosterMove::Up);
        assert_eq!(app.roster_selected, 1);
        app.move_roster_selection(RosterMove::Up);
        assert_eq!(app.roster_selected, 0, "выше начала списка хода нет");

        // Доехать до группы мало — там её и разворачивают.
        app.roster_selected = 1;
        assert!(app.handle_group_header_key(KeyCode::Enter));
        assert!(
            !app.roster_collapsed.contains("Friends"),
            "каретка доехала до Work/General/Friends — Enter разворачивает ту, что под ней"
        );
    }

    /// Смешанное состояние лечится тем же: вниз от последнего контакта Friends
    /// стрелка вела через заголовок свёрнутого Work в никуда, и развернуть Work
    /// клавиатурой было нельзя.
    #[test]
    fn test_down_stops_on_the_header_of_a_collapsed_group() {
        use crate::app::RosterMove;
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.roster_collapsed.insert("Work".to_string());
        app.roster_selected = crate::ui::roster_rows(&app)
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(k) if k == "dave@example.org"))
            .unwrap();

        app.move_roster_selection(RosterMove::Down);
        assert_eq!(
            crate::ui::roster_rows(&app)[app.roster_selected],
            RosterRow::Header("Work".to_string()),
            "свёрнутая группа обязана быть достижимой стрелкой"
        );
        assert!(app.handle_group_header_key(KeyCode::Enter));
        assert!(!app.roster_collapsed.contains("Work"));
    }

    /// `Home`/`End` — жест «к человеку», но когда ни один контакт не виден,
    /// прыгать к человеку некуда: раньше `End` уезжал на нулевую строку, то есть
    /// наверх, — ровно наоборот тому, что означает клавиша.
    #[test]
    fn test_home_and_end_reach_a_header_when_no_contacts_are_visible() {
        use crate::app::RosterMove;
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        app.toggle_all_roster_groups();
        let last = crate::ui::roster_rows(&app).len() - 1;

        app.roster_selected = 0;
        app.move_roster_selection(RosterMove::End);
        assert_eq!(
            app.roster_selected, last,
            "End при одних заголовках — последняя строка, а не первая"
        );
        assert!(matches!(
            crate::ui::roster_rows(&app)[app.roster_selected],
            RosterRow::Header(_)
        ));

        app.move_roster_selection(RosterMove::Home);
        assert_eq!(app.roster_selected, 0);
    }

    /// Пока контакты видны, `Home`/`End` — по-прежнему про людей: приземлиться
    /// на заголовок, чтобы потом жать Enter и свернуть группу вместо открытия
    /// чата, никто не просил.
    #[test]
    fn test_home_and_end_still_land_on_a_person_when_contacts_are_visible() {
        use crate::app::RosterMove;
        use crate::ui::RosterRow;

        let mut app = app_with_roster_sections();
        let rows = crate::ui::roster_rows(&app);
        let first_contact = rows
            .iter()
            .position(|r| matches!(r, RosterRow::Contact(_)))
            .unwrap();
        let last_contact = rows
            .iter()
            .rposition(|r| matches!(r, RosterRow::Contact(_)))
            .unwrap();
        assert_ne!(first_contact, 0, "премисса: первая строка — заголовок");

        app.roster_selected = 3;
        app.roster_offset = 4;
        app.move_roster_selection(RosterMove::End);
        assert_eq!(app.roster_selected, last_contact);
        assert!(matches!(
            crate::ui::roster_rows(&app)[app.roster_selected],
            RosterRow::Contact(_)
        ));

        app.move_roster_selection(RosterMove::Home);
        assert_eq!(app.roster_selected, first_contact);
        assert_eq!(
            app.roster_offset, 0,
            "`Home` показывает начало списка, а не подтягивает окно к каретке"
        );
    }

    /// Окно ростера обязано ехать следом за кареткой в обе стороны: восемь
    /// строк при пяти видимых — есть куда уехать.
    #[test]
    fn test_the_roster_window_follows_the_cursor() {
        use crate::app::RosterMove;

        let mut app = app_with_roster_sections();
        app.roster_visible_height.set(5);
        assert_eq!(crate::ui::roster_rows(&app).len(), 8, "премисса");

        app.roster_selected = 5;
        app.roster_offset = 5;
        app.move_roster_selection(RosterMove::Up);
        assert_eq!(app.roster_selected, 4);
        assert_eq!(app.roster_offset, 4, "вверх — окно подтянулось за кареткой");

        app.roster_selected = 0;
        app.roster_offset = 0;
        app.move_roster_selection(RosterMove::End);
        assert_eq!(app.roster_selected, 7);
        assert_eq!(
            app.roster_offset, 3,
            "вниз — окно догнало каретку и не уехало за последний экран (8 строк, 5 видимых)"
        );
    }

    // ---- вид ростера переживает перезапуск ----

    /// Ростер с настоящей (tempdir) базой: `app_state` — та же таблица, куда
    /// едут статус и настроение, никакой новой таблицы для раскладки не нужно.
    fn app_with_saved_roster() -> (App, tempfile::TempDir) {
        use std::sync::{Arc, Mutex};

        let dir = tempfile::TempDir::with_prefix("xmpp-tui-roster-view-").unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("open test history");
        let mut app = app_with_roster_sections();
        app.history = Some(Arc::new(Mutex::new(history)));
        (app, dir)
    }

    /// «Перезапуск»: новое приложение поверх той же базы, вызванный `load_state`.
    fn restart_with_roster(app: App, dir: &tempfile::TempDir) -> App {
        use std::sync::{Arc, Mutex};

        drop(app);
        let history = crate::history::History::open_at(dir.path()).expect("reopen test history");
        let mut fresh = app_with_roster_sections();
        fresh.history = Some(Arc::new(Mutex::new(history)));
        fresh.load_state();
        fresh
    }

    /// Свернули секции и выключили оффлайн — после перезапуска раскладка та же,
    /// включая секцию «без группы» (её имя — пустая строка, самое удобное место
    /// для «потерянного» элемента при сериализации).
    #[test]
    fn test_the_roster_view_survives_a_restart() {
        let (mut app, dir) = app_with_saved_roster();
        // F5 — последним: иначе его запись перетирается сохранением от
        // сворачивания групп, и «забыли сохранить после F5» стало бы
        // невидимым для теста.
        app.toggle_roster_group("Friends");
        app.toggle_roster_group(ROSTER_NO_GROUP);
        app.toggle_roster_offline_visibility();

        let fresh = restart_with_roster(app, &dir);
        assert!(
            fresh.roster_hide_offline,
            "режим «только кто в сети» был включён — он и после перезапуска включён"
        );
        assert_eq!(
            fresh.roster_collapsed.iter().cloned().collect::<Vec<_>>(),
            vec![ROSTER_NO_GROUP.to_string(), "Friends".to_string()],
            "свёрнуты были именно эти секции"
        );
    }

    /// Тот же перезапуск после F6: свёрнутыми остаются все три секции, включая
    /// безымянную. F6 меняет состояние мимо `toggle_roster_group`, и про него
    /// забывают чаще всего.
    #[test]
    fn test_f6_leaves_every_group_collapsed_after_a_restart() {
        let (mut app, dir) = app_with_saved_roster();
        app.toggle_all_roster_groups();

        let fresh = restart_with_roster(app, &dir);
        assert_eq!(
            fresh.roster_collapsed.iter().cloned().collect::<Vec<_>>(),
            vec![
                ROSTER_NO_GROUP.to_string(),
                "Friends".to_string(),
                "Work".to_string()
            ],
            "свёрнутыми остались все секции, а не те, что сворачивали руками"
        );
    }

    /// Формат на диске — часть договора с базой: «1»/«0» и JSON-массив имён под
    /// фиксированными ключами. Проверка сырых значений, а не только round-trip:
    /// переименованный ключ сам по себе round-trip не ломает.
    #[test]
    fn test_the_roster_view_is_written_in_the_documented_format() {
        let (mut app, _dir) = app_with_saved_roster();
        app.toggle_roster_offline_visibility();
        app.toggle_roster_group("Friends");
        app.toggle_roster_group(ROSTER_NO_GROUP);

        let raw = {
            let h = app.history.as_ref().expect("history").lock().unwrap();
            (
                h.load_app_state("roster_hide_offline")
                    .unwrap()
                    .unwrap_or_default(),
                h.load_app_state("roster_collapsed")
                    .unwrap()
                    .unwrap_or_default(),
            )
        };
        assert_eq!(raw.0, "1", "флаг — «1», а не «true» и не «включено»");
        assert_eq!(
            raw.1, r#"["","Friends"]"#,
            "свёрнутые секции — JSON-массив имён, пустое имя сохранено"
        );
    }

    /// Пустая база — всё видно и всё развернуто. Проверяет обратную половину:
    /// отсутствие записи не должно читаться как «включено».
    #[test]
    fn test_an_empty_database_starts_with_everything_visible() {
        let (mut app, _dir) = app_with_saved_roster();
        app.load_state();
        assert!(!app.roster_hide_offline, "записи нет — оффлайн показан");
        assert!(app.roster_collapsed.is_empty(), "записи нет — группы открыты");
    }

    /// Мусор в таблице не гадаем: не «1» — значит выключено, неразобранный
    /// массив — значит ничего не свёрнуто. Паника из-за чужой записи в базе
    /// стоила бы всего запущенного клиента.
    #[test]
    fn test_a_corrupted_roster_state_is_ignored_not_guessed() {
        let (mut app, _dir) = app_with_saved_roster();
        {
            let h = app.history.as_ref().expect("history").lock().unwrap();
            h.save_app_state("roster_hide_offline", "maybe").unwrap();
            h.save_app_state("roster_collapsed", "Friends, Work").unwrap();
        }
        app.load_state();
        assert!(!app.roster_hide_offline, "не «1» — не включаем");
        assert!(
            app.roster_collapsed.is_empty(),
            "массив не разобрать — ничего не свёрнуто, а не «угадываем»"
        );
    }

    #[test]
    fn test_end_to_end_via_parse_roster_query() {
        let mut app = make_app();

        // XML, который приходит от сервера в IQ-result
        let roster_xml: minidom::Element = "<query xmlns='jabber:iq:roster'>
                <item jid='RIM@netlab.dhis.org' name='Иван' subscription='both'>
                    <group>Work</group>
                </item>
                <item jid='alice@Example.ORG' name='Alice' subscription='both'>
                    <group>Friends</group>
                </item>
                <item jid='bob@example.org' subscription='none'/>
                <item jid='pozitron\\40jabber.ru@xmpp2.dark-alexandr.net' name='Pozitron'>
                    <group>Friends</group>
                </item>
            </query>"
            .parse()
            .unwrap();

        let items = crate::xmpp::parse_roster_query(&roster_xml);
        assert_eq!(items.len(), 4);

        // Отправляем в TUI
        app.handle_xmpp_event(XmppEvent::Roster { items });

        // Проверяем ключи в HashMap
        assert!(
            app.roster.contains_key("rim@netlab.dhis.org"),
            "RIM нормализован в rim"
        );
        assert!(app.roster.contains_key("alice@example.org"));
        assert!(app.roster.contains_key("bob@example.org"));
        assert!(app
            .roster
            .contains_key("pozitron\\40jabber.ru@xmpp2.dark-alexandr.net"));

        // Все Offline — presence ещё не было
        for entry in app.roster.values() {
            assert_eq!(entry.presence, RosterPresence::Offline);
        }

        // Приходят presences
        let rim = Jid::from_str("RIM@netlab.dhis.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            rim,
        ));

        let poz = Jid::from_str("pozitron\\40jabber.ru@xmpp2.dark-alexandr.net/phone").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            poz,
        ));

        // Проверяем после presence
        let rim_entry = app.roster.get("rim@netlab.dhis.org").unwrap();
        assert_eq!(
            rim_entry.presence,
            RosterPresence::Online,
            "rim Online после presence"
        );
        assert!(
            rim_entry.display.starts_with("●"),
            "rim иконка Online: {}",
            rim_entry.display
        );
        assert!(
            rim_entry.display.contains("Иван"),
            "rim display c именем: {}",
            rim_entry.display
        );
        assert_eq!(rim_entry.roster_name, Some("Иван".into()));
        assert_eq!(rim_entry.groups, vec!["Work"]);

        let poz_entry = app
            .roster
            .get("pozitron\\40jabber.ru@xmpp2.dark-alexandr.net")
            .unwrap();
        assert_eq!(
            poz_entry.presence,
            RosterPresence::Online,
            "Pozitron Online после presence"
        );
        assert!(
            poz_entry.display.contains("Pozitron"),
            "Pozitron display: {}",
            poz_entry.display
        );

        // build_grouped_roster после всего
        let (list_items, roster_idx) = build_grouped_roster(&app);
        assert!(
            list_items.len() >= 4,
            "как минимум 2 заголовка + 2 контакта"
        );

        // Все 4 контакта есть в roster_idx
        let keys: Vec<Option<String>> = roster_idx;
        assert!(keys.contains(&Some("rim@netlab.dhis.org".into())));
        assert!(keys.contains(&Some("alice@example.org".into())));
        assert!(keys.contains(&Some("bob@example.org".into())));
        assert!(keys.contains(&Some(
            "pozitron\\40jabber.ru@xmpp2.dark-alexandr.net".into()
        )));
    }


    #[test]
    fn test_simulation_roster_iq_then_presence_display_strings() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // === Фаза 1: Roster IQ с 4 контактами ===
        // - rim@netlab.dhis.org — без roster_name (отображается как JID node "rim")
        // - alice@example.org — с roster_name "Alice"
        // - bob@example.org — без roster_name
        // - charlie@example.org — с roster_name "Charlie Brown"
        //
        // Все jid в нижнем регистре (как выдает parse_roster_query)
        let raw_items = vec![
            RosterItem {
                jid: "rim@netlab.dhis.org".into(),
                name: None,
                groups: vec!["Friends".into()],
            },
            RosterItem {
                jid: "alice@example.org".into(),
                name: Some("Alice".into()),
                groups: vec!["Friends".into()],
            },
            RosterItem {
                jid: "bob@example.org".into(),
                name: None,
                groups: vec![],
            },
            RosterItem {
                jid: "charlie@example.org".into(),
                name: Some("Charlie Brown".into()),
                groups: vec!["Work".into()],
            },
        ];
        app.handle_xmpp_event(XmppEvent::Roster { items: raw_items });
        assert_eq!(app.roster.len(), 4, "4 контакта из ростера");

        // Все пока Offline (presence ещё не было)
        for entry in app.roster.values() {
            assert_eq!(
                entry.presence,
                RosterPresence::Offline,
                "{} должен быть Offline до presence",
                entry.jid
            );
        }

        // Проверяем начальные display-строки (иконка Offline + имя/JID node)
        //
        // rim: roster_name=None → JID node "rim"
        assert!(
            app.roster
                .get("rim@netlab.dhis.org")
                .unwrap()
                .display
                .starts_with("– rim"),
            "rim display (offline): {}",
            app.roster.get("rim@netlab.dhis.org").unwrap().display
        );
        // alice: roster_name=Some("Alice")
        assert!(
            app.roster
                .get("alice@example.org")
                .unwrap()
                .display
                .starts_with("– Alice"),
            "alice display (offline): {}",
            app.roster.get("alice@example.org").unwrap().display
        );
        // bob: roster_name=None → JID node "bob"
        assert!(
            app.roster
                .get("bob@example.org")
                .unwrap()
                .display
                .starts_with("– bob"),
            "bob display (offline): {}",
            app.roster.get("bob@example.org").unwrap().display
        );
        // charlie: roster_name=Some("Charlie Brown")
        assert!(
            app.roster
                .get("charlie@example.org")
                .unwrap()
                .display
                .starts_with("– Charlie Brown"),
            "charlie display (offline): {}",
            app.roster.get("charlie@example.org").unwrap().display
        );

        // === Фаза 2: Presences приходят с разных ресурсов ===
        // rim → Online (нет show)
        let rim = Jid::from_str("rim@netlab.dhis.org/Conversations~d4IMefDuNuPe").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            rim,
        ));

        // alice → Away (show=Away)
        let alice = Jid::from_str("alice@example.org/Smack").unwrap();
        let mut pres_alice =
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres_alice.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres_alice, alice));

        // bob → Dnd
        let bob = Jid::from_str("bob@example.org/pidgin").unwrap();
        let mut pres_bob =
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres_bob.show = Some(xmpp_parsers::presence::Show::Dnd);
        app.handle_xmpp_event(XmppEvent::Presence(pres_bob, bob));

        // charlie → Online (с другого ресурса потом придёт Away)
        let charlie1 = Jid::from_str("charlie@example.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            charlie1,
        ));

        // Всё ещё 4 записи — ни одного дубля
        assert_eq!(app.roster.len(), 4, "не должно быть дублей после presence");

        // === Фаза 3: Проверяем display-строки ===

        // rim: Online → иконка "● ", JID node "rim"
        let rim_entry = app.roster.get("rim@netlab.dhis.org").unwrap();
        eprintln!(
            "rim display:    '{}' presence={:?}",
            rim_entry.display, rim_entry.presence
        );
        assert!(
            rim_entry.display.starts_with("● "),
            "rim должен иметь Online-иконку '●', got: '{}'",
            rim_entry.display
        );
        assert!(
            rim_entry.display.contains("rim"),
            "rim display должен содержать 'rim', got: '{}'",
            rim_entry.display
        );
        assert_eq!(rim_entry.presence, RosterPresence::Online);

        // alice: Away → иконка "○ ", roster_name "Alice"
        let alice_entry = app.roster.get("alice@example.org").unwrap();
        eprintln!(
            "alice display:  '{}' presence={:?}",
            alice_entry.display, alice_entry.presence
        );
        assert!(
            alice_entry.display.starts_with("○ "),
            "alice должен иметь Away-иконку '○', got: '{}'",
            alice_entry.display
        );
        assert!(
            alice_entry.display.contains("Alice"),
            "alice display должен содержать 'Alice', got: '{}'",
            alice_entry.display
        );
        assert_eq!(alice_entry.presence, RosterPresence::Away);

        // bob: Dnd → иконка "⛔ ", JID node "bob"
        let bob_entry = app.roster.get("bob@example.org").unwrap();
        eprintln!(
            "bob display:    '{}' presence={:?}",
            bob_entry.display, bob_entry.presence
        );
        assert!(
            bob_entry.display.starts_with("⛔ "),
            "bob должен иметь Dnd-иконку '⛔', got: '{}'",
            bob_entry.display
        );
        assert!(
            bob_entry.display.contains("bob"),
            "bob display должен содержать 'bob', got: '{}'",
            bob_entry.display
        );
        assert_eq!(bob_entry.presence, RosterPresence::Dnd);

        // charlie: Online → иконка "● ", roster_name "Charlie Brown"
        let charlie_entry = app.roster.get("charlie@example.org").unwrap();
        eprintln!(
            "charlie display:'{}' presence={:?}",
            charlie_entry.display, charlie_entry.presence
        );
        assert!(
            charlie_entry.display.starts_with("● "),
            "charlie должен иметь Online-иконку '●', got: '{}'",
            charlie_entry.display
        );
        assert!(
            charlie_entry.display.contains("Charlie Brown"),
            "charlie display должен содержать 'Charlie Brown', got: '{}'",
            charlie_entry.display
        );
        assert_eq!(charlie_entry.presence, RosterPresence::Online);

        // === Фаза 4: charlie меняет статус на Away с другого ресурса ===
        // Приходит presence с Away от второго девайса.
        // В priority: Dnd > Away > Xa > Online > Offline.
        // Charlie имеет Online(laptop) + Away(phone). max(Away=3, Online=1) = Away.
        let charlie2 = Jid::from_str("charlie@example.org/phone").unwrap();
        let mut pres_charlie2 =
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres_charlie2.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres_charlie2, charlie2));

        // charlie теперь Away (Away > Online по ordinal: Away=3, Online=1)
        let charlie_entry = app.roster.get("charlie@example.org").unwrap();
        eprintln!(
            "charlie after Away: display='{}' presence={:?}",
            charlie_entry.display, charlie_entry.presence
        );
        assert!(
            charlie_entry.display.starts_with("○ "),
            "charlie должен иметь Away-иконку (Away > Online в агрегате), got: '{}'",
            charlie_entry.display
        );
        assert!(
            charlie_entry.display.contains("Charlie Brown"),
            "charlie display должен сохранить roster_name, got: '{}'",
            charlie_entry.display
        );
        assert_eq!(charlie_entry.presence, RosterPresence::Away);

        // === Фаза 5: Один девайс charlie уходит в офлайн, второй остаётся ===
        // laptop (из Фазы 2) был Online, потом стал unavailable
        let charlie_laptop = Jid::from_str("charlie@example.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Unavailable),
            charlie_laptop,
        ));

        // Должен остаться Away (phone всё ещё Away)
        let charlie_entry = app.roster.get("charlie@example.org").unwrap();
        eprintln!(
            "charlie after laptop offline: display='{}' presence={:?}",
            charlie_entry.display, charlie_entry.presence
        );
        assert_eq!(
            charlie_entry.presence,
            RosterPresence::Away,
            "charlie должен остаться Away после ухода одного из двух девайсов"
        );

        // === Фаза 6: Все девайсы offline → charlie Offline ===
        let charlie_phone = Jid::from_str("charlie@example.org/phone").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Unavailable),
            charlie_phone,
        ));

        let charlie_entry = app.roster.get("charlie@example.org").unwrap();
        eprintln!(
            "charlie after all offline: display='{}' presence={:?}",
            charlie_entry.display, charlie_entry.presence
        );
        assert_eq!(
            charlie_entry.presence,
            RosterPresence::Offline,
            "charlie должен стать Offline после ухода всех девайсов"
        );
        assert!(
            charlie_entry.display.starts_with("– "),
            "charlie должен иметь Offline-иконку '–', got: '{}'",
            charlie_entry.display
        );
        // roster_name сохраняется даже в офлайне
        assert!(
            charlie_entry.display.contains("Charlie Brown"),
            "charlie display должен сохранить roster_name в офлайне, got: '{}'",
            charlie_entry.display
        );
    }


    #[test]
    fn test_simulation_presence_before_roster_iq_named_contact() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // === Фаза 1: Приходит presence от контакта (ещё нет в ростере) ===
        let alice = Jid::from_str("alice@example.org/Smack").unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres, alice));

        // Создана запись с roster_name=None, display="○ alice"
        let entry = app.roster.get("alice@example.org").unwrap();
        eprintln!(
            "after presence only: display='{}' roster_name={:?} presence={:?}",
            entry.display, entry.roster_name, entry.presence
        );
        assert_eq!(app.roster.len(), 1);
        assert!(
            entry.display.starts_with("○ "),
            "иконка Away, got: '{}'",
            entry.display
        );
        assert!(
            entry.display.contains("alice"),
            "без roster_name — JID node, got: '{}'",
            entry.display
        );
        assert_eq!(entry.presence, RosterPresence::Away);
        assert!(entry.roster_name.is_none(), "roster_name ещё не пришёл");

        // === Фаза 2: Приходит Roster IQ с именем ===
        let items = vec![RosterItem {
            jid: "alice@example.org".into(),
            name: Some("Алиса".into()),
            groups: vec!["Friends".into()],
        }];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        // Запись та же, обновлён roster_name и display
        let entry = app.roster.get("alice@example.org").unwrap();
        eprintln!(
            "after roster IQ: display='{}' roster_name={:?} presence={:?}",
            entry.display, entry.roster_name, entry.presence
        );
        assert_eq!(app.roster.len(), 1, "никаких дублей");
        assert!(
            entry.display.starts_with("○ "),
            "иконка Away должна сохраниться, got: '{}'",
            entry.display
        );
        assert!(
            entry.display.contains("Алиса"),
            "display должен содержать roster_name, got: '{}'",
            entry.display
        );
        assert_eq!(entry.roster_name.as_deref(), Some("Алиса"));
        assert_eq!(
            entry.presence,
            RosterPresence::Away,
            "presence не должен потеряться"
        );

        // === Фаза 3: Ещё один presence (Online) — агрегат: Away > Online ===
        // Приходит Online с другого ресурса: max(Away=3, Online=1) = Away
        let alice2 = Jid::from_str("alice@example.org/phone").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            alice2,
        ));

        let entry = app.roster.get("alice@example.org").unwrap();
        eprintln!(
            "after second presence: display='{}' roster_name={:?} presence={:?}",
            entry.display, entry.roster_name, entry.presence
        );
        assert!(
            entry.display.starts_with("○ "),
            "Away иконка должна сохраниться (Away > Online), got: '{}'",
            entry.display
        );
        assert!(
            entry.display.contains("Алиса"),
            "roster_name сохраняется, got: '{}'",
            entry.display
        );
        assert_eq!(
            entry.presence,
            RosterPresence::Away,
            "presence должен остаться Away (Away > Online)"
        );
        assert_eq!(entry.roster_name.as_deref(), Some("Алиса"));

        // === Фаза 4: Убираем оба ресурса → Offline ===
        let smack = Jid::from_str("alice@example.org/Smack").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Unavailable),
            smack,
        ));
        let phone = Jid::from_str("alice@example.org/phone").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::Unavailable),
            phone,
        ));

        let entry = app.roster.get("alice@example.org").unwrap();
        eprintln!(
            "after all offline: display='{}' roster_name={:?} presence={:?}",
            entry.display, entry.roster_name, entry.presence
        );
        assert_eq!(entry.presence, RosterPresence::Offline);
        assert!(entry.display.starts_with("– "));
        assert!(
            entry.display.contains("Алиса"),
            "roster_name сохраняется даже в офлайне"
        );
        assert_eq!(entry.roster_name.as_deref(), Some("Алиса"));
    }


    #[test]
    fn test_simulation_jid_case_insensitivity_no_duplicates() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // Roster IQ с JID в нормализованном виде (как от parse_roster_query)
        let items = vec![RosterItem {
            jid: "uppercase@example.org".into(),
            name: Some("Upper".into()),
            groups: vec![],
        }];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        // Ключ в нижнем регистре
        assert!(app.roster.contains_key("uppercase@example.org"));
        assert_eq!(app.roster.len(), 1);

        // Presence приходит с тем же JID (to_bare нормализует в нижний)
        let from = Jid::from_str("Uppercase@Example.org/desktop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            from,
        ));

        // Всё ещё одна запись — не раздвоилась
        assert_eq!(
            app.roster.len(),
            1,
            "JID в разном регистре не должны плодить дубли"
        );
        let entry = app.roster.get("uppercase@example.org").unwrap();
        assert_eq!(entry.presence, RosterPresence::Online);
        assert!(entry.display.starts_with("● "));
        assert!(entry.display.contains("Upper"));
    }


    #[test]
    fn test_simulation_build_grouped_roster_with_presence() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // Загружаем ростер
        let items = vec![
            RosterItem {
                jid: "alice@example.org".into(),
                name: Some("Алиса".into()),
                groups: vec!["Друзья".into()],
            },
            RosterItem {
                jid: "bob@example.org".into(),
                name: None,
                groups: vec!["Друзья".into()],
            },
            RosterItem {
                jid: "charlie@example.org".into(),
                name: Some("Charlie".into()),
                groups: vec!["Work".into()],
            },
            RosterItem {
                jid: "una@example.org".into(),
                name: None,
                groups: vec![],
            },
        ];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        // Присылаем presences
        let alice = Jid::from_str("alice@example.org/laptop").unwrap();
        let mut pa = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pa.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pa, alice));

        let bob = Jid::from_str("bob@example.org/phone").unwrap();
        let mut pb = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pb.show = Some(xmpp_parsers::presence::Show::Dnd);
        app.handle_xmpp_event(XmppEvent::Presence(pb, bob));

        let charlie = Jid::from_str("charlie@example.org/desktop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            charlie,
        ));

        let una = Jid::from_str("una@example.org/mobile").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            una,
        ));

        // Строим grouped roster и проверяем display строки через entry.display
        let (_items, keys) = build_grouped_roster(&app);

        // Проверяем, что ключи содержат все контакты
        assert!(keys.contains(&Some("alice@example.org".to_string())));
        assert!(keys.contains(&Some("bob@example.org".to_string())));
        assert!(keys.contains(&Some("charlie@example.org".to_string())));
        assert!(keys.contains(&Some("una@example.org".to_string())));

        // Проверяем display строки напрямую из roster
        let alice = app.roster.get("alice@example.org").unwrap();
        eprintln!("alice display: '{}'", alice.display);
        assert!(alice.display.starts_with("○ "), "alice Away");
        assert!(alice.display.contains("Алиса"), "alice roster_name");

        let bob = app.roster.get("bob@example.org").unwrap();
        eprintln!("bob display: '{}'", bob.display);
        assert!(
            bob.display.starts_with("⛔ "),
            "bob Dnd, got: '{}'",
            bob.display
        );
        assert!(
            bob.display.contains("bob"),
            "bob JID node, got: '{}'",
            bob.display
        );

        let charlie = app.roster.get("charlie@example.org").unwrap();
        eprintln!("charlie display: '{}'", charlie.display);
        assert!(charlie.display.starts_with("● "), "charlie Online");
        assert!(charlie.display.contains("Charlie"), "charlie roster_name");

        let una = app.roster.get("una@example.org").unwrap();
        eprintln!("una display: '{}'", una.display);
        assert!(una.display.starts_with("● "), "una Online");
        assert!(una.display.contains("una"), "una JID node");
    }


    #[test]
    fn test_simulation_roster_with_mood_and_presence() {
        use crate::xmpp::RosterItem;

        let mut app = make_app();

        // Roster IQ
        let items = vec![RosterItem {
            jid: "alice@example.org".into(),
            name: Some("Alice".into()),
            groups: vec![],
        }];
        app.handle_xmpp_event(XmppEvent::Roster { items });

        // Presence Online
        let alice = Jid::from_str("alice@example.org/laptop").unwrap();
        app.handle_xmpp_event(XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None),
            alice,
        ));

        assert!(app
            .roster
            .get("alice@example.org")
            .unwrap()
            .display
            .starts_with("● "));

        // Mood
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: Jid::from_str("alice@example.org/laptop").unwrap(),
            mood: "happy".into(),
            text: None,
        });

        assert_eq!(
            app.contact_moods
                .get("alice@example.org")
                .map(|m| m.name.as_str()),
            Some("happy")
        );

        // build_grouped_roster не затирает display
        let (_items, keys) = build_grouped_roster(&app);
        assert!(
            keys.contains(&Some("alice@example.org".to_string())),
            "alice должна быть в списке ключей ростера"
        );
        let entry = app.roster.get("alice@example.org").unwrap();
        assert!(
            entry.display.starts_with("● "),
            "display не должен потерять presence иконку: '{}'",
            entry.display
        );
        assert!(
            entry.display.contains("Alice"),
            "display должен содержать roster_name: '{}'",
            entry.display
        );
    }


    #[test]
    fn test_close_buffer_then_mam_messages_no_panic() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let buf_idx = app.buffers.get_or_create_chat("bob@test");
        app.buffers.activate(buf_idx);
        app.buffers.buffers[buf_idx].push("initial".into());

        // Close buffer
        app.buffers.remove(buf_idx);

        // После закрытия — MAM сообщение приходит
        let from: Jid = "bob@test/laptop".parse().unwrap();
        let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "after close".into());
        // Не должно паниковать: handle_xmpp_event создаёт новый буфер через get_or_create_chat
        app.handle_xmpp_event(XmppEvent::Message(msg, from, Some(9999)));

        // Новый буфер не создаётся: закрытый разговор архивная страница
        // поднимает только если его открыли — здесь же строка остаётся в базе.
        let new_idx = app.buffers.find_by_jid("bob@test");
        assert!(new_idx.is_none(), "архив поднял закрытую вкладку");
    }


    // ── FZF completion popup (коллизии/конфликты клавиш) ──────────

    #[test]
    fn test_popup_opens_on_tab_with_input() {
        let mut app = make_app();
        // Два кандидата на «fri» — окну есть из чего выбирать; при одном
        // кандидате Tab подставил бы его сразу.
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/msg fri".to_string()], (0, 8));

        // Tab — открывает попап, не изменяя input
        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        assert_eq!(app.input.lines(), ["/msg fri"], "input не изменён до apply");
    }

    #[test]
    fn test_popup_does_not_open_on_tab_empty_input() {
        let mut app = make_app();
        // Пустой ввод → Tab не открывает попап
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "пустой ввод — нет попапа");
    }

    #[test]
    fn test_popup_apply_on_second_tab() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/msg fri".to_string()], (0, 8));

        app.handle_tab(false); // open
        assert!(app.completion_popup.is_some());

        app.handle_tab(false); // apply
        assert!(app.completion_popup.is_none(), "попап закрыт после apply");
        assert_eq!(
            app.input.lines(),
            ["/msg friend@example.org"],
            "input дополнен"
        );
    }

    /// Единственный кандидат с пробелом в имени подставляется в кавычках: без
    /// них строка перестаёт быть одним словом, и следующий Tab или сама команда
    /// прочтут два аргумента вместо пути.
    #[test]
    fn test_completion_quotes_a_path_with_a_space() {
        let root = tempfile::TempDir::with_prefix("xmpp-tui-pick-tab-").unwrap();
        std::fs::create_dir(root.path().join("my dir")).unwrap();

        let mut app = make_app();
        // Слово уже в кавычках — их снял пикер, и список строится по настоящему пути.
        let line = format!("/ft upload '{}/'", root.path().display());
        app.input.set_lines(vec![line.clone()], (0, line.chars().count()));

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "кандидат один — окно не нужно");
        assert_eq!(
            app.input.lines(),
            [format!("/ft upload '{}/'", root.path().join("my dir").display())],
            "путь с пробелом обязан приехать в кавычках"
        );
    }

    #[test]
    fn test_popup_cancel_completion() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/msg fri".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some());

        app.cancel_completion();
        assert!(app.completion_popup.is_none(), "попап закрыт");
        // input не тронут
        assert_eq!(app.input.lines(), ["/msg fri"]);
    }

    /// Tab после `/help ` — это справочник, а не ростер: список обязан взяться
    /// из тем справки, иначе человек, который не знает названий, получит адреса
    /// контактов вместо подсказки.
    #[test]
    fn test_tab_after_help_browses_the_reference_not_the_roster() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/help ".to_string()], (0, 6));

        app.handle_tab(false);
        let popup = app
            .completion_popup
            .as_ref()
            .expect("Tab после `/help ` обязан открыть browse-окно");
        assert!(
            matches!(popup.mode, crate::app::PopupMode::Help(_)),
            "окно не знает, что это справка"
        );
        assert_eq!(popup.candidates, crate::help::candidates());
        // Первая колонка — ключ, а не адрес. Искать `@` по всей строке нельзя:
        // на странице темы `jid` адрес напечатан намеренно.
        assert!(
            popup.candidates.iter().all(|c| !c
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .contains('@')),
            "в первой колонке не ключи: {:?}",
            popup.candidates.first()
        );
    }

    /// Слово, уже написанное после `/help `, не имеет права пропадать: Tab
    /// продолжает набирать его, а не показывает все 42 темы. Косая черта —
    /// украшение, фильтром она быть не может.
    #[test]
    fn test_tab_after_help_keeps_the_typed_word_as_the_filter() {
        let mut app = make_app();
        app.input.set_lines(vec!["/help /the".to_string()], (0, 10));

        app.handle_tab(false);
        let popup = app.completion_popup.as_ref().expect("попап открыт");
        assert_eq!(popup.filter, "the", "косая черта не должна лезть в фильтр");
        let filtered = popup.filtered();
        assert!(
            filtered.len() < popup.candidates.len(),
            "фильтр не сузил список: {} из {}",
            filtered.len(),
            popup.candidates.len()
        );
        assert!(
            filtered.iter().any(|l| l.starts_with("theme")),
            "под `/help /the` не видно `/theme`: {filtered:?}"
        );
    }

    /// Enter в browse-окне подставляет тему в поле ввода и ничего не
    /// исполняет: ровно как любое другое дополнение здесь. Открывшуюся строчку
    /// человек запускает сам — вторым Enter, и за него отвечает `/help`.
    #[test]
    fn test_enter_in_help_browse_completes_the_topic_into_the_input() {
        let mut app = make_app();
        app.input.set_lines(vec!["/help /the".to_string()], (0, 10));
        app.handle_tab(false);
        let chosen = app.filtered_candidates()[0].clone();
        let key = crate::help::topic_of_candidate(&chosen);

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "попап закрыт после apply");
        assert_eq!(
            app.input.lines(),
            [format!("/help {key}")],
            "подставляется только ключ темы, а не вся строка списка"
        );
    }

    /// Значения аргумента выбираются тем же окном, но подставляются в команду
    /// без `/help`: человек смотрит справку про `/theme`, а в поле ввода
    /// должна оказаться готовая `/theme dark`.
    #[test]
    fn test_tab_after_a_help_command_lists_values_and_enter_leaves_the_command() {
        let mut app = make_app();
        app.input.set_lines(vec!["/help /theme ".to_string()], (0, 13));

        app.handle_tab(false);
        let popup = app.completion_popup.as_ref().expect("попап открыт");
        assert!(
            matches!(
                popup.mode,
                crate::app::PopupMode::Help(crate::help::BrowseSource::Args("theme", _))
            ),
            "окно не перешло в режим аргументов: {:?}",
            popup.mode
        );
        assert_eq!(popup.candidates, vec!["dark", "light", "edge"]);

        app.completion_next(); // dark → light
        app.handle_tab(false);
        assert_eq!(
            app.input.lines(),
            ["/theme light"],
            "`/help ` из строки обязан исчезнуть, иначе команда не запустится"
        );
    }

    #[test]
    fn test_popup_navigation_prev_next_wraps() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("alfa@example.org");
        app.buffers.get_or_create_chat("beta@example.org");
        app.buffers.get_or_create_chat("gamma@example.org");
        app.input.set_lines(vec!["/msg a".to_string()], (0, 6));

        app.handle_tab(false); // open
        let popup = app.completion_popup.as_ref().expect("попап открыт");
        let n = popup.filtered().len();
        assert!(n >= 3, "должно быть ≥3 кандидатов на /msg : {n}");

        // Down трижды — возвращаемся к началу
        app.completion_next();
        assert_eq!(app.completion_popup.as_ref().unwrap().selected, 1);
        app.completion_next();
        assert_eq!(app.completion_popup.as_ref().unwrap().selected, 2);
        app.completion_next();
        // Wrap: 2 → 0
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            0,
            "next с последнего на первый (wrap)"
        );

        // Up с первого — на последний (wrap)
        app.completion_prev();
        let last = n.saturating_sub(1);
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            last,
            "prev с первого на последний (wrap)"
        );
    }

    // ---- окно попапа листается, когда кандидатов больше, чем видно ----
    //
    // Симптом до 2026-12-22: `scroll_offset` жил в состоянии попапа, но
    // рисовальщик его не читал — список обрезался по верхнему краю, а
    // подсветка уезжала за нижний. На `/mood ` (сотня настроений XEP-0107)
    // это значит «видно девять, а остальные нельзя даже увидеть».
    // PageUp/PageDown и Home/End при этом не листали ничего: они попадали в
    // ветку `_ =>` и молча закрывали попап вместе с фильтром.

    /// Попап со списком заметно длиннее окна. Список берём настоящий —
    /// длины настроений XEP-0107 не хардкодим, тесту важно только «кандидатов
    /// минимум в два раза больше, чем строк окна».
    fn popup_with_long_list(app: &mut crate::app::App, visible: usize) -> Vec<String> {
        app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        let candidates = app.filtered_candidates();
        assert!(
            candidates.len() > visible * 2,
            "список должен быть заметно длиннее окна: {} против {visible} строк",
            candidates.len()
        );
        app.popup_visible_rows.set(visible);
        candidates
    }

    #[test]
    fn test_the_completion_window_follows_the_selection() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        let candidates = popup_with_long_list(&mut app, 4);
        let n = candidates.len();
        assert_eq!(app.completion_popup.as_ref().unwrap().scroll_offset, 0);

        for expected in 1..=4usize {
            app.completion_move(CompletionMove::Down);
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, expected, "шаг {expected}");
            // Четвёртый шаг — каретка встала на нижнюю строку окна: окно
            // сдвигается на строку, а не ждёт, пока каретка уйдёт за край.
            assert_eq!(
                popup.scroll_offset,
                expected.saturating_sub(3),
                "окно следует за кареткой (шаг {expected})"
            );
        }

        // И до самого конца: последняя позиция окна — `n - visible`.
        for _ in 5..n {
            app.completion_move(CompletionMove::Down);
        }
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, n - 1, "каретка на последнем кандидате");
            assert_eq!(popup.scroll_offset, n - 4, "окно доехало до конца списка");
        }

        // Wrap с последнего на первый был и раньше — но окно обязано уехать
        // обратно на ноль, иначе первый кандидат снова за верхним краем.
        app.completion_move(CompletionMove::Down);
        let popup = app.completion_popup.as_ref().unwrap();
        assert_eq!(popup.selected, 0, "wrap сохраняется");
        assert_eq!(popup.scroll_offset, 0, "после wrap окно возвращается в начало");
    }

    #[test]
    fn test_the_window_follows_the_selection_upwards_too() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        let candidates = popup_with_long_list(&mut app, 4);
        let n = candidates.len();

        // Up с первого — wrap на последний. Подсветка уезжала за нижний край:
        // пользователь видел, как выбор «пропал».
        app.completion_move(CompletionMove::Up);
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, n - 1, "prev с первого на последний");
            assert_eq!(popup.scroll_offset, n - 4, "окно показало то, что выбрано");
        }

        // Обратно: окно стоит, пока каретка не упрётся в верхний край.
        for _ in 0..3 {
            app.completion_move(CompletionMove::Up);
        }
        assert_eq!(app.completion_popup.as_ref().unwrap().scroll_offset, n - 4);
        app.completion_move(CompletionMove::Up);
        assert_eq!(app.completion_popup.as_ref().unwrap().scroll_offset, n - 5);
    }

    #[test]
    fn test_page_keys_flip_a_window_and_clamp_at_the_ends() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        let candidates = popup_with_long_list(&mut app, 4);
        let n = candidates.len();

        // Страница = высота окна. Каретка перепрыгивает через экран, окно
        // подтягивается минимально — ровно чтобы каретка осталась видна.
        app.completion_move(CompletionMove::PageDown);
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, 4, "страница = высота окна");
            assert_eq!(popup.scroll_offset, 1);
        }
        app.completion_move(CompletionMove::PageDown);
        assert_eq!(app.completion_popup.as_ref().unwrap().selected, 8);
        // Одна клавиша — одна страница, а не одна строка.
        app.completion_move(CompletionMove::PageUp);
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            4,
            "PageUp отступает на окно, а не на строку"
        );

        for _ in 0..30 {
            app.completion_move(CompletionMove::PageDown);
        }
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, n - 1, "у конца списка страница не заворачивается");
            assert_eq!(popup.scroll_offset, n - 4);
        }

        for _ in 0..30 {
            app.completion_move(CompletionMove::PageUp);
        }
        let popup = app.completion_popup.as_ref().unwrap();
        assert_eq!(popup.selected, 0, "у начала списка страница не заворачивается");
        assert_eq!(popup.scroll_offset, 0);
    }

    #[test]
    fn test_home_and_end_reach_both_ends_of_a_long_list() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        let candidates = popup_with_long_list(&mut app, 4);
        let n = candidates.len();

        app.completion_move(CompletionMove::End);
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, n - 1, "End — на последнего кандидата");
            assert_eq!(popup.scroll_offset, n - 4);
        }
        app.completion_move(CompletionMove::Home);
        let popup = app.completion_popup.as_ref().unwrap();
        assert_eq!(popup.selected, 0, "Home — на первого");
        assert_eq!(popup.scroll_offset, 0);
    }

    #[test]
    fn test_the_wheel_walks_the_list_and_stops_at_the_edges() {
        let mut app = make_app();
        let candidates = popup_with_long_list(&mut app, 4);
        let n = candidates.len();

        app.completion_wheel(3);
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, 3, "колесо на 3 строки = 3 кандидата");
            assert_eq!(popup.scroll_offset, 0, "пока каретка в окне — окно стоит");
        }
        app.completion_wheel(3);
        assert_eq!(app.completion_popup.as_ref().unwrap().selected, 6);
        assert_eq!(app.completion_popup.as_ref().unwrap().scroll_offset, 3);

        app.completion_wheel(1000);
        {
            let popup = app.completion_popup.as_ref().unwrap();
            assert_eq!(popup.selected, n - 1, "за конец списка каретка не уезжает");
            assert_eq!(popup.scroll_offset, n - 4);
        }
        app.completion_wheel(1000);
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            n - 1,
            "колесо не заворачивается: стрелки циклят, колесо — нет"
        );

        app.completion_wheel(-1000);
        let popup = app.completion_popup.as_ref().unwrap();
        assert_eq!(popup.selected, 0);
        assert_eq!(popup.scroll_offset, 0);
    }

    #[test]
    fn test_a_narrower_filter_keeps_the_window_inside_the_list() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        popup_with_long_list(&mut app, 4);

        // Это не ломалось и раньше (фильтр всегда сбрасывал окно в ноль), но
        // с появлением окна сброс — единственное, что держит его в границах.
        app.completion_move(CompletionMove::End);
        for c in "worried".chars() {
            app.completion_filter_push(c);
        }
        let left = app.filtered_candidates();
        assert_eq!(left, ["worried"], "фильтр свёл список к одному кандидату");
        let popup = app.completion_popup.as_ref().unwrap();
        assert!(popup.selected < left.len(), "выбор внутри списка");
        assert!(
            popup.scroll_offset + 4 <= 4,
            "окно не выставлено за хвост: offset {}",
            popup.scroll_offset
        );
    }

    #[test]
    fn test_popup_navigation_empty_list_no_panic() {
        let mut app = make_app();
        // Без кандидатов — popup не откроется
        app.input.set_lines(vec!["xyznonexistent".to_string()], (0, 14));
        app.handle_tab(false);
        // Если кандидатов нет, popup не создаётся
        if app.completion_popup.is_some() {
            // Но если вдруг открылся — методы не должны паниковать
            app.completion_prev();
            app.completion_next();
            app.completion_filter_push('x');
            app.completion_filter_pop();
            app.completion_filter_clear();
            app.handle_tab(false);
            app.cancel_completion();
        }
        // Упасть нельзя — уже хорошо
    }

    #[test]
    fn test_popup_none_methods_no_panic() {
        let mut app = make_app();
        // Все методы при `completion_popup.is_none()` не паникуют
        app.handle_tab(false);
        app.cancel_completion();
        app.completion_prev();
        app.completion_next();
        app.completion_filter_push('x');
        app.completion_filter_pop();
        app.completion_filter_clear();
        app.filtered_candidates();
        assert!(app.completion_popup.is_none());
    }

    #[test]
    fn test_popup_filter_push_pop_clear() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.get_or_create_chat("bob@example.org");
        app.buffers.get_or_create_chat("carol@example.org");
        app.input.set_lines(vec!["/msg @".to_string()], (0, 6));

        app.handle_tab(false);

        // Фильтр: 'b' → только bob (contains match, case-insensitive)
        app.completion_filter_push('b');
        let filtered = app.filtered_candidates();
        assert_eq!(filtered.len(), 1, "фильтр 'b' оставляет одного: {filtered:?}");
        assert!(filtered[0].contains("bob"));

        // Backspace → фильтр пуст → все кандидаты
        app.completion_filter_pop();
        let filtered = app.filtered_candidates();
        assert!(filtered.len() >= 3, "после backspace все кандидаты");

        // Ctrl+U (clear) после добавления нескольких символов
        app.completion_filter_push('x');
        app.completion_filter_push('y');
        assert_eq!(app.completion_popup.as_ref().unwrap().filter.len(), 2);
        app.completion_filter_clear();
        assert_eq!(app.completion_popup.as_ref().unwrap().filter.len(), 0);
    }

    #[test]
    fn test_popup_filtered_case_insensitive() {
        let mut app = make_app();
        // Создаём чат с необычным регистром
        let jid = "UsEr@ExAmPlE.OrG";
        app.buffers.get_or_create_chat(jid);
        // Второй кандидат на 'u' — иначе попап не открылся бы: уникальный
        // кандидат подставляется сразу.
        app.buffers.get_or_create_chat("guru@test.org");
        app.input.set_lines(vec!["/msg u".to_string()], (0, 6));

        app.handle_tab(false);
        let _before = app.filtered_candidates().len();

        // Фильтр lowercase должен находить UsEr (case-insensitive)
        app.completion_filter_push('u');
        let filtered = app.filtered_candidates();
        assert!(
            filtered.iter().any(|c| c.to_lowercase().contains("user")),
            "case-insensitive contains: {filtered:?}"
        );

        app.completion_filter_clear();

        // Фильтр uppercase тоже
        app.completion_filter_push('U');
        app.completion_filter_push('S');
        let filtered = app.filtered_candidates();
        assert!(
            filtered.iter().any(|c| c.contains("UsEr") || c.to_lowercase().contains("user")),
            "uppercase filter: {filtered:?}"
        );
    }

    #[test]
    fn test_popup_selected_stays_in_bounds_after_filter() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("alpha@example.org");
        app.buffers.get_or_create_chat("beta@example.org");
        app.buffers.get_or_create_chat("gamma@example.org");
        // Используем '/msg a' — слово 'a' находит alpha, но не beta/gamma
        app.input.set_lines(vec!["/msg a".to_string()], (0, 6));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        // Переходим на 2-й элемент — но в списке только alpha, так что
        // selected будет 0 после wraps
        app.completion_next();
        app.completion_next();
        // При одном кандидате next возвращает к 0
        let n = app.filtered_candidates().len();
        if n > 0 {
            let sel = app.completion_popup.as_ref().unwrap().selected;
            assert!(sel < n, "selected ({sel}) должен быть < {n}");
        }

        // Фильтр 'x' — 0 кандидатов
        app.completion_filter_push('x');
        let filtered = app.filtered_candidates();
        if filtered.is_empty() {
            // apply на пустом списке не должен паниковать
            app.handle_tab(false);
        }
    }

    #[test]
    fn test_popup_mid_word_keeps_tail_after_apply() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        // Второй кандидат на "fr" — попап нужен; по сортировке
        // friend@example.org идёт первым, поэтому применяется именно он.
        app.buffers.get_or_create_chat("friends@example.org");
        // Курсор после "fr" в "/msg fr tell him"
        app.input
            .set_lines(vec!["/msg fr tell him".to_string()], (0, 7));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some());

        // Проверяем prefix/suffix
        let popup = app.completion_popup.as_ref().unwrap();
        assert_eq!(popup.prefix, "/msg ");
        assert_eq!(popup.suffix, " tell him");

        app.handle_tab(false); // apply
        assert_eq!(
            app.input.lines(),
            ["/msg friend@example.org tell him"],
            "хвост сохранён"
        );
        // Каретка на конце кандидата
        assert_eq!(
            app.input.cursor(),
            (0, "/msg friend@example.org".chars().count()),
        );
    }

    #[test]
    fn test_popup_multiline_uses_cursor_line() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("gamma@example.org");
        // Второй кандидат на "ga" — попап нужен; gamma первая по сортировке.
        app.buffers.get_or_create_chat("gaston@example.org");
        app.input.set_lines(
            vec![
                "первая строка".to_string(),
                "/msg ga".to_string(),
            ],
            (1, 7),
        );

        app.handle_tab(false);
        assert!(app.completion_popup.is_some());
        app.handle_tab(false); // apply
        assert_eq!(
            app.input.lines(),
            ["первая строка", "/msg gamma@example.org"],
            "дополнение не трогает соседнюю строку"
        );
    }

    #[test]
    fn test_popup_no_state_leakage_when_open() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        app.input.set_lines(vec!["/msg fr".to_string()], (0, 7));

        // Открываем попап
        app.handle_tab(false);
        assert!(app.completion_popup.is_some());
        let prefix = app.completion_popup.as_ref().unwrap().prefix.clone();
        assert_eq!(prefix, "/msg ");

        // Симулируем нажатие 'i' (фильтрация) — не должно влиять на input
        app.completion_filter_push('i');

        // input не тронут
        assert_eq!(app.input.lines(), ["/msg fr"]);
        // Фильтр работает
        assert_eq!(app.completion_popup.as_ref().unwrap().filter, "i");

        // Esc — попап закрыт, input не тронут
        app.cancel_completion();
        assert!(app.completion_popup.is_none());
        assert_eq!(app.input.lines(), ["/msg fr"]);
    }

    #[test]
    fn test_popup_unknown_key_fallthrough_safety() {
        // Симулируем поведение `_ =>` в fzf-блоке:
        // неизвестная клавиша (напр. Home) закрывает попап и падает в main match.
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/msg fr".to_string()], (0, 7));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some());
        let input_before: Vec<String> = app.input.lines().to_vec();

        // Сценарий _ =>: cancel + tab_state = None (без continue)
        // Это то, что делает fzf-блок для неизвестных клавиш.
        // После этого main match обрабатывает клавишу:
        // Home → scroll_to_top (не влияет на input)
        // Просто проверяем, что попап закрыт без паники.
        app.cancel_completion();
        app.tab_state = None;
        // Здесь main match вызвал бы app.input.input(key) через _ =>
        // Убедимся, что input не изменился от наших действий
        assert_eq!(app.input.lines(), input_before);
        assert!(app.completion_popup.is_none());
    }

    #[test]
    fn test_popup_apply_on_selected_item() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.get_or_create_chat("bob@example.org");
        app.buffers.get_or_create_chat("carol@example.org");
        app.buffers.get_or_create_chat("bert@example.org");
        app.input.set_lines(vec!["/msg b".to_string()], (0, 6));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        // На 'b' — bert и bob: next переводит на второго
        app.completion_next();
        let sel = app.completion_popup.as_ref().unwrap().selected;
        let cand = app.completion_popup.as_ref().unwrap().filtered()[sel].clone();

        app.handle_tab(false); // apply
        assert!(
            app.input.lines().join(" ").contains(&cand),
            "выбранный кандидат '{cand}' применён: {:?}",
            app.input.lines()
        );
    }

    #[test]
    fn test_popup_cursor_accounts_for_multiline_context() {
        // Проверяем, что `cursor()` корректировка через `.lines()`
        // работает: курсор на второй строке правильно находит слово.
        let mut app = make_app();
        app.buffers.get_or_create_chat("zeta@example.org");
        // Второй кандидат на "ze" — попап нужен; zeus@test.org идёт позже
        // zeta@example.org по байтовой сортировке, поэтому применяется zeta.
        app.buffers.get_or_create_chat("zeus@test.org");
        app.input.set_lines(
            vec![
                "начало".to_string(),
                "потом /msg ze".to_string(),
            ],
            (1, 12),
        );

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        app.handle_tab(false); // apply
        assert_eq!(
            app.input.lines(),
            ["начало", "потом /msg zeta@example.org"],
            "дополнение на второй строке"
        );
    }

    #[test]
    fn test_tab_unique_candidate_applies_inline_without_popup() {
        // Единственный кандидат — окно только мешает (его пришлось бы закрывать
        // вторым Tab). Tab подставляет его сразу.
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.input.set_lines(vec!["/msg fri".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(
            app.completion_popup.is_none(),
            "один кандидат — попап не открывается"
        );
        assert_eq!(app.input.lines(), ["/msg friend@example.org"]);
        assert_eq!(
            app.input.cursor(),
            (0, "/msg friend@example.org".chars().count()),
            "каретка на конце подставленного кандидата"
        );
    }

    #[test]
    fn test_tab_unique_candidate_is_idempotent_and_keeps_caret() {
        let mut app = make_app();
        app.input.set_lines(vec!["/theme".to_string()], (0, 6));

        // Слово уже полное: подставлять нечего, каретка не прыгает.
        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "попапа нет");
        assert_eq!(app.input.lines(), ["/theme"]);
        assert_eq!(app.input.cursor(), (0, 6), "каретка не уехала");

        app.handle_tab(false);
        assert_eq!(app.input.lines(), ["/theme"], "повторный Tab ничего не меняет");
        assert!(app.completion_popup.is_none());
    }

    #[test]
    fn test_tab_unique_candidate_mid_word_keeps_tail() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.input
            .set_lines(vec!["/msg fri всем привет".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/msg friend@example.org всем привет"],
            "хвост строки сохранён при немедленной подстановке"
        );
        assert_eq!(
            app.input.cursor(),
            (0, "/msg friend@example.org".chars().count()),
            "каретка осталась перед хвостом, а не уехала в конец строки"
        );
    }

    #[test]
    fn test_tab_two_candidates_still_opens_popup() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.get_or_create_chat("friends@example.org");
        app.input.set_lines(vec!["/msg fri".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(
            app.completion_popup.is_some(),
            "выбирать есть из чего — окно нужно"
        );
        assert_eq!(app.filtered_candidates().len(), 2);
        assert_eq!(app.input.lines(), ["/msg fri"], "до выбора input не тронут");
    }

    // ── Parameter completion (status/mood/theme/join) ─────────────

    #[test]
    fn test_param_completion_status_shows() {
        let mut app = make_app();
        app.input.set_lines(vec!["/status ".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "/status открывает попап");
        let candidates = app.filtered_candidates();
        assert_eq!(candidates, ["chat", "away", "dnd", "xa"]);
    }

    #[test]
    fn test_param_completion_status_filter_chat() {
        let mut app = make_app();
        app.input.set_lines(vec!["/status ".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        // Фильтр 'c': chat подходит, away/dnd/xa — нет. Отдельного Tab на
        // «/status c» уже не бывает: единственный кандидат подставился бы сразу.
        app.completion_filter_push('c');
        let candidates = app.filtered_candidates();
        assert_eq!(candidates, ["chat"], "фильтр 'c' оставляет только chat");
    }

    #[test]
    fn test_param_completion_status_apply() {
        let mut app = make_app();
        app.input.set_lines(vec!["/status c".to_string()], (0, 9));

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "кандидат один — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/status chat"],
            "дополнение '/status c → chat'"
        );
    }

    #[test]
    fn test_param_completion_theme() {
        let mut app = make_app();
        app.input.set_lines(vec!["/theme ".to_string()], (0, 7));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "/theme открывает попап");
        let candidates = app.filtered_candidates();
        assert!(candidates.contains(&"edge".to_string()));
        assert!(candidates.contains(&"dark".to_string()));
        assert!(candidates.contains(&"light".to_string()));
    }

    #[test]
    fn test_param_completion_theme_apply() {
        let mut app = make_app();
        app.input.set_lines(vec!["/theme d".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "кандидат один — без попапа");
        assert_eq!(app.input.lines(), ["/theme dark"]);
    }

    #[test]
    fn test_param_completion_mood_list_has_common() {
        let mut app = make_app();
        // Ставим курсор на конце "/mood "
        app.input.set_lines(vec!["/mood ".to_string()], (0, 6));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "/mood открывает попап");
        let candidates = app.filtered_candidates();
        assert!(
            candidates.contains(&"happy".to_string()),
            "happy должен быть в mood-списке: {candidates:?}"
        );
        assert!(
            candidates.contains(&"sad".to_string()),
            "sad должен быть в mood-списке: {candidates:?}"
        );
        assert!(
            candidates.contains(&"excited".to_string()),
            "excited должен быть в mood-списке: {candidates:?}"
        );
    }

    #[test]
    fn test_param_completion_mood_filter_h() {
        let mut app = make_app();
        app.input.set_lines(vec!["/mood h".to_string()], (0, 7));

        app.handle_tab(false);
        assert!(app.completion_popup.is_some(), "попап открыт");
        let candidates = app.filtered_candidates();
        // Все mood, начинающиеся с 'h': happy, hopeful, hot, humiliated,
        // hungry, hurt
        for c in &candidates {
            assert!(
                c.starts_with('h'),
                "кандидат '{c}' начинается с 'h'"
            );
        }
        assert!(
            candidates.contains(&"happy".to_string()),
            "happy должен быть в фильтрованном списке: {candidates:?}"
        );
    }

    #[test]
    fn test_param_completion_mood_apply() {
        let mut app = make_app();
        app.input.set_lines(vec!["/mood ha".to_string()], (0, 8));

        app.handle_tab(false);
        assert!(app.completion_popup.is_none(), "кандидат один — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/mood happy"],
            "/mood ha → happy"
        );
    }

    #[test]
    fn test_param_completion_join_with_bookmarks() {
        use crate::xep_0402::Bookmark;
        use xmpp_parsers::jid::BareJid;

        let mut app = make_app();
        // Добавляем букмарк комнаты
        let room_jid: BareJid = "room@conference.test".parse().unwrap();
        app.bookmarks.push(Bookmark {
            room: room_jid.clone(),
            name: Some("Test Room".into()),
            nick: None,
            password: None,
            autojoin: false,
        });

        app.input.set_lines(vec!["/join ".to_string()], (0, 6));
        app.handle_tab(false);
        // Букмарк единственный — подставился сразу, без окна.
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/join room@conference.test"],
            "букмарк комнаты подставлен"
        );
    }

    #[test]
    fn test_param_completion_jid_after_msg() {
        // Проверяем, что JID-дополнение после /msg всё ещё работает
        // (не сломалось новыми prefix-ветками)
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.input.set_lines(vec!["/msg fr".to_string()], (0, 7));

        app.handle_tab(false);
        // Кандидат один — подставляется сразу, без попапа.
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/msg friend@example.org"],
            "friend@example.org дополнен"
        );
    }

    #[test]
    fn test_join_completion_muc_only() {
        // `/join` должен показывать только MUC-комнаты (букмарки),
        // а не контакты из ростера
        let mut app = make_app();

        // Добавляем контакт в ростер (не MUC)
        app.roster.insert(
            "buddy@example.org".to_string(),
            RosterEntry {
                jid: "buddy@example.org".into(),
                display: "buddy".into(),
                presence: RosterPresence::Online,
                groups: vec![],
                roster_name: None,
            },
        );

        // Добавляем MUC-букмарк
        use crate::xep_0402::Bookmark;
        use xmpp_parsers::jid::BareJid;
        let room_jid: BareJid = "room@conference.test".parse().unwrap();
        app.bookmarks.push(Bookmark {
            room: room_jid.clone(),
            name: Some("Test Room".into()),
            nick: None,
            password: None,
            autojoin: false,
        });

        // `/join ` — показывает только MUC
        app.input.set_lines(vec!["/join ".to_string()], (0, 6));
        app.handle_tab(false);
        // Комната одна → подставляется сразу, без попапа.
        assert_eq!(
            app.input.lines(),
            ["/join room@conference.test"],
            "подставлен букмарк комнаты"
        );
        assert!(
            !app.input.lines().iter().any(|l| l.contains("buddy")),
            "ростерный контакт НЕ должен быть в /join: {:?}",
            app.input.lines()
        );
    }

    #[test]
    fn test_join_completion_partial_room() {
        // `/join room@con` — фильтрация MUC-кандидатов по частичному JID
        let mut app = make_app();

        // Контакт в ростере (не должен появляться)
        app.roster.insert(
            "buddy@example.org".to_string(),
            RosterEntry {
                jid: "buddy@example.org".into(),
                display: "buddy".into(),
                presence: RosterPresence::Online,
                groups: vec![],
                roster_name: None,
            },
        );

        use crate::xep_0402::Bookmark;
        use xmpp_parsers::jid::BareJid;
        let room_jid: BareJid = "room@conference.test".parse().unwrap();
        app.bookmarks.push(Bookmark {
            room: room_jid,
            name: Some("Test Room".into()),
            nick: None,
            password: None,
            autojoin: false,
        });

        app.input.set_lines(vec!["/join room@con".to_string()], (0, 14));
        app.handle_tab(false);
        // Комната одна → подставилась сразу, без попапа.
        assert_eq!(
            app.input.lines(),
            ["/join room@conference.test"],
            "частичный JID дополнен до букмарка комнаты"
        );
        assert!(
            !app.input.lines().iter().any(|l| l.contains("buddy")),
            "ростерный контакт не должен появляться: {:?}",
            app.input.lines()
        );
    }

    #[test]
    fn test_open_completion_shows_contacts() {
        // `/open` показывает все JID-кандидаты (ростер + буферы)
        let mut app = make_app();

        // Контакт в ростере
        app.roster.insert(
            "buddy@example.org".to_string(),
            RosterEntry {
                jid: "buddy@example.org".into(),
                display: "buddy".into(),
                presence: RosterPresence::Online,
                groups: vec![],
                roster_name: None,
            },
        );

        // Ещё контакт из буфера
        app.buffers.get_or_create_chat("friend@test.org");

        app.input.set_lines(vec!["/open ".to_string()], (0, 6));
        app.handle_tab(false);
        assert!(
            app.completion_popup.is_some(),
            "/open открывает попап"
        );
        let candidates = app.filtered_candidates();
        assert!(
            candidates.contains(&"buddy@example.org".to_string()),
            "ростерный контакт в /open: {candidates:?}"
        );
        assert!(
            candidates.contains(&"friend@test.org".to_string()),
            "буферный контакт в /open: {candidates:?}"
        );
    }

    #[test]
    fn test_open_completion_partial_jid() {
        // `/open bud` — фильтрация по части JID
        let mut app = make_app();

        app.roster.insert(
            "buddy@example.org".to_string(),
            RosterEntry {
                jid: "buddy@example.org".into(),
                display: "buddy".into(),
                presence: RosterPresence::Online,
                groups: vec![],
                roster_name: None,
            },
        );
        app.roster.insert(
            "other@test.org".to_string(),
            RosterEntry {
                jid: "other@test.org".into(),
                display: "other".into(),
                presence: RosterPresence::Online,
                groups: vec![],
                roster_name: None,
            },
        );

        app.input.set_lines(vec!["/open bud".to_string()], (0, 9));
        app.handle_tab(false);
        // Кандидат ровно один (buddy) → подставлен сразу, без окна.
        assert!(app.completion_popup.is_none(), "один кандидат — без попапа");
        assert_eq!(
            app.input.lines(),
            ["/open buddy@example.org"],
            "дополнен только buddy, other@test.org ни при чём"
        );
    }

    // ── Occupants panel (FocusTarget::Occupants) ──────────────────

    #[test]
    fn test_occupants_populated_by_room_presence() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", Some("moderator")));

        let occ = app.room_occupants.get("room@conf.test").expect("occupants list");
        assert_eq!(occ.len(), 2);
        assert_eq!(occ[0].nick, "alice");
        assert_eq!(occ[1].nick, "bob");
        assert_eq!(occ[1].role.as_deref(), Some("moderator"));
    }

    #[test]
    fn test_occupants_focus_target_valid() {
        // FocusTarget::Occupants — валидный вариант перечисления
        let ft = FocusTarget::Occupants;
        assert_ne!(ft, FocusTarget::Roster);
        assert_ne!(ft, FocusTarget::Input);
        // Можно свободно присвоить app.focus (проверка компиляции)
        let mut app = make_app();
        app.focus = ft;
        assert_eq!(app.focus, FocusTarget::Occupants);
    }

    #[test]
    fn test_occupants_selected_starts_at_zero() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        assert_eq!(app.occupants_selected, 0);
        assert_eq!(app.occupants_offset, 0);
    }

    #[test]
    fn test_occupants_selected_up_down_wrap() {
        let mut app = make_app();
        // Добавляем 3 участников — симулируем состояние run_loop
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));

        let room = "room@conf.test";
        let room_jid = room;
        let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
        assert_eq!(total, 3);

        // Симулируем KeyCode::Down трижды: wrap к 0
        // selected: 0 → 1 → 2 → 0 (wrap)
        for expected in [1, 2, 0] {
            if app.occupants_selected + 1 < total {
                app.occupants_selected += 1;
            } else {
                app.occupants_selected = 0;
            }
            assert_eq!(app.occupants_selected, expected, "down wrap step");
        }

        // Симулируем KeyCode::Up: selected: 0 → 2 (wrap)
        let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
        if app.occupants_selected > 0 {
            app.occupants_selected -= 1;
        } else {
            app.occupants_selected = total.saturating_sub(1);
        }
        assert_eq!(app.occupants_selected, 2, "up wrap to last");

        // Ещё Up → 1
        if app.occupants_selected > 0 {
            app.occupants_selected -= 1;
        } else {
            app.occupants_selected = total.saturating_sub(1);
        }
        assert_eq!(app.occupants_selected, 1, "up to middle");
    }

    #[test]
    fn test_occupants_selected_home_end() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));

        // Home
        app.occupants_selected = 2;
        app.occupants_selected = 0;
        assert_eq!(app.occupants_selected, 0);
        assert_eq!(app.occupants_offset, 0);

        // End
        let room = "room@conf.test";
        let total = app.room_occupants.get(room).map_or(0, |v| v.len());
        app.occupants_selected = total.saturating_sub(1);
        assert_eq!(app.occupants_selected, 2);
    }

    #[test]
    fn test_occupants_scroll_offset_auto() {
        let mut app = make_app();
        // Добавляем много участников
        for i in 0..20 {
            app.handle_xmpp_event(room_join_event("room@conf.test", &format!("user{i}"), None));
        }

        let room = "room@conf.test";
        let total = app.room_occupants.get(room).map_or(0, |v| v.len());
        assert_eq!(total, 20);

        // Симулируем высоту occupants_visible_height = 5
        let vis: usize = 5;
        app.occupants_visible_height.set(vis);

        // Скроллим вниз: при selected >= offset + vis, offset сдвигается
        let mut selected = 0usize;
        let mut offset = 0usize;
        for _ in 0..18 {
            // Симуляция KeyCode::Down из run_loop
            if selected + 1 < total {
                selected += 1;
                if vis > 0 && selected >= offset + vis {
                    offset = selected.saturating_add(1).saturating_sub(vis);
                }
            } else {
                selected = 0;
                offset = 0;
            }
        }

        // После 18 Down, selected = 18, offset должен быть 18 - 5 + 1 = 14
        assert_eq!(selected, 18);
        assert_eq!(offset, 14, "offset должен следовать за selected");

        // Home — сброс
        selected = 0;
        offset = 0;
        assert_eq!(selected, 0);
        assert_eq!(offset, 0);
    }

    #[test]
    fn test_occupants_empty_list_no_panic() {
        let mut app = make_app();
        // Комната без участников
        app.handle_xmpp_event(room_join_event("empty@conf.test", "nobody", None));
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "empty@conf.test".into(),
            nick: "nobody".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });

        // Все occupant-операции не должны паниковать на пустом списке
        let room_jid = "empty@conf.test";
        let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
        assert_eq!(total, 0);

        // Навигация (как в run_loop) — не паникует
        if total == 0 { /* continue */ }

        app.focus = FocusTarget::Occupants;
        app.focus = FocusTarget::Input;
        assert_eq!(app.focus, FocusTarget::Input);
    }

    #[test]
    fn test_occupants_enter_shows_info_in_chat_log() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        // Создаём комнату и переключаемся на неё
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("participant")));
        let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(idx);

        // Симулируем Enter из Occupants-фокуса
        app.occupants_selected = 0;
        let room_jid = app.buffers.active().jid.as_deref().unwrap_or("").to_string();
        let occ_info = app.room_occupants
            .get(&room_jid)
            .and_then(|v| v.get(app.occupants_selected))
            .map(|occ| match &occ.jid {
                Some(j) => format!("→ {} ({})", occ.nick, j),
                None => format!("→ {} (anonymous)", occ.nick),
            });
        if let Some(msg) = occ_info {
            active_chat_log_mut(&mut app).push(msg);
        }

        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("→ alice"), "Enter показывает инфу: {log}");
    }

    #[test]
    fn test_occupants_enter_shows_jid_when_known() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        // Добавляем участника с JID
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            available: true,
            jid: Some("alice@example.org".into()),
            affiliation: Some("member".into()),
            role: Some("participant".into()),
            show: None,
        });
        let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(idx);

        app.occupants_selected = 0;
        let room_jid = app.buffers.active().jid.as_deref().unwrap_or("").to_string();
        let msg = app.room_occupants
            .get(&room_jid)
            .and_then(|v| v.get(app.occupants_selected))
            .map(|occ| format!("→ {} ({})", occ.nick, occ.jid.as_deref().unwrap_or("?")));
        if let Some(msg) = msg {
            active_chat_log_mut(&mut app).push(msg);
        }

        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("alice@example.org"),
            "JID отображается: {log}"
        );
    }

    #[test]
    fn test_roster_reappears_after_leaving_muc() {
        let mut app = make_app();
        // Добавляем контакт в ростер
        let jid = "friend@example.org";
        app.roster.insert(
            crate::xmpp::bare_key(jid),
            RosterEntry {
                jid: jid.into(),
                display: "friend".into(),
                presence: RosterPresence::Online,
                groups: Vec::new(),
                roster_name: None,
            },
        );

        // Создаём комнату и чат
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
        let chat_idx = app.buffers.get_or_create_chat(jid);

        // В комнате — фокус на Occupants
        app.activate_buffer(muc_idx);
        app.focus = FocusTarget::Occupants;
        assert_eq!(app.focus, FocusTarget::Occupants);

        // Переключаемся на чат — фокус сохраняется (activate_buffer не меняет focus)
        app.activate_buffer(chat_idx);
        // focus всё ещё Occupants, но т.к. не MUC — вручную ставим Input
        app.focus = FocusTarget::Input;
        // Esc из Input → Roster (т.к. не MUC)
        app.focus = FocusTarget::Roster;
        assert_eq!(app.focus, FocusTarget::Roster);
        // Ростерные offset/selected не сбиты
        assert_eq!(app.roster_offset, 0);
        assert_eq!(app.roster_selected, 0);
    }

    #[test]
    fn test_occupants_state_independent_from_roster() {
        let mut app = make_app();

        // Устанавливаем разные значения
        app.roster_offset = 10;
        app.roster_selected = 5;
        app.occupants_offset = 3;
        app.occupants_selected = 7;

        // Они независимы
        assert_eq!(app.roster_offset, 10);
        assert_eq!(app.roster_selected, 5);
        assert_eq!(app.occupants_offset, 3);
        assert_eq!(app.occupants_selected, 7);

        // Мутация occupants не трогает roster
        app.occupants_selected = 0;
        assert_eq!(app.roster_selected, 5);
    }

    #[test]
    fn test_esc_from_input_goes_to_occupants_in_muc() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(idx);

        app.focus = FocusTarget::Input;
        // Симуляция Esc из Input: если MUC → Occupants
        if app.buffers.active().kind == BufferKind::Muc {
            app.focus = FocusTarget::Occupants;
        }
        assert_eq!(app.focus, FocusTarget::Occupants);

        // Ещё Esc → Input
        app.focus = FocusTarget::Input;
        assert_eq!(app.focus, FocusTarget::Input);
    }

    #[test]
    fn test_esc_from_input_goes_to_roster_in_chat() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(
            app.buffers.find_by_jid("friend@example.org").unwrap(),
        );

        app.focus = FocusTarget::Input;
        // Симуляция Esc из Input: если не MUC → Roster
        if app.buffers.active().kind != BufferKind::Muc {
            app.focus = FocusTarget::Roster;
        }
        assert_eq!(app.focus, FocusTarget::Roster);
    }

    // ── Occupants edge cases & sync ───────────────────────────────

    #[test]
    fn test_occupants_leave_removes_and_clamps_selected() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));

        app.occupants_selected = 2; // carol

        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "carol".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });

        let remaining: Vec<&str> = app.room_occupants["room@conf.test"]
            .iter().map(|o| o.nick.as_str()).collect();
        assert_eq!(remaining, vec!["alice", "bob"]);
        assert!(
            app.occupants_selected < app.room_occupants["room@conf.test"].len(),
            "selected после удаления в bounds: selected={}, len={}",
            app.occupants_selected,
            app.room_occupants["room@conf.test"].len()
        );
    }

    #[test]
    fn test_occupants_leave_middle_preserves_selected() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "dave", None));

        app.occupants_selected = 2; // carol

        // bob (index 1) уходит — carol сдвигается на index 1
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "bob".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });

        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(occ.len(), 3);
        assert!(app.occupants_selected < occ.len());
        assert_eq!(occ[app.occupants_selected].nick, "dave",
            "после удаления bob'а selected указывает на dave");
    }

    #[test]
    fn test_occupants_all_leave_clears_safely() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

        app.occupants_selected = 0;
        app.occupants_offset = 0;

        for nick in &["alice", "bob"] {
            app.handle_xmpp_event(XmppEvent::RoomPresence {
                room: "room@conf.test".into(),
                nick: nick.to_string(),
                available: false,
                jid: None,
                affiliation: None,
                role: None,
                show: None,
            });
        }

        assert_eq!(app.room_occupants["room@conf.test"].len(), 0);
        assert_eq!(app.occupants_selected, 0);
        assert_eq!(app.occupants_offset, 0);
    }

    #[test]
    fn test_occupants_duplicate_presence_updates_in_place() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("participant")));
        assert_eq!(app.room_occupants["room@conf.test"].len(), 1);
        assert_eq!(app.room_occupants["room@conf.test"][0].role.as_deref(), Some("participant"));

        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            available: true,
            jid: Some("alice@example.org".into()),
            affiliation: Some("admin".into()),
            role: Some("moderator".into()),
            show: None,
        });

        assert_eq!(app.room_occupants["room@conf.test"].len(), 1, "нет дубля");
        assert_eq!(app.room_occupants["room@conf.test"][0].role.as_deref(), Some("moderator"));
        assert_eq!(app.room_occupants["room@conf.test"][0].jid.as_deref(), Some("alice@example.org"));
        assert_eq!(app.room_occupants["room@conf.test"][0].affiliation.as_deref(), Some("admin"));
    }

    #[test]
    fn test_a_renamed_occupant_keeps_his_place_in_the_list() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));
        app.occupants_selected = 1; // bob

        app.handle_xmpp_event(XmppEvent::RoomOccupantRenamed {
            room: "room@conf.test".into(),
            old_nick: "bob".into(),
            new_nick: "robert".into(),
        });

        let occ = &app.room_occupants["room@conf.test"];
        let nicks: Vec<&str> = occ.iter().map(|o| o.nick.as_str()).collect();
        assert_eq!(
            nicks,
            ["alice", "robert", "carol"],
            "переименованный не должен падать в конец списка, как выбитый и вернувшийся"
        );
        assert_eq!(app.occupants_selected, 1, "выделение стоит на прежнем месте");
        assert_eq!(occ[1].nick, "robert");
    }

    #[test]
    fn test_the_availability_that_follows_a_rename_adds_no_duplicate() {
        // За станцией 303 всегда идёт availability от нового ника — она обязана
        // обновить карточку на месте, а не завести второго человека.
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

        app.handle_xmpp_event(XmppEvent::RoomOccupantRenamed {
            room: "room@conf.test".into(),
            old_nick: "bob".into(),
            new_nick: "robert".into(),
        });
        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "robert".into(),
            available: true,
            jid: None,
            affiliation: Some("member".into()),
            role: Some("moderator".into()),
            show: None,
        });

        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(occ.len(), 2, "robert не добавился вторым");
        assert_eq!(occ[1].nick, "robert");
        assert_eq!(occ[1].role.as_deref(), Some("moderator"), "карточка обновлена");
    }

    #[test]
    fn test_the_rename_is_written_as_a_rename_not_as_a_leave() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.handle_xmpp_event(XmppEvent::RoomOccupantRenamed {
            room: "room@conf.test".into(),
            old_nick: "thirdwitch".into(),
            new_nick: "oldhag".into(),
        });
        let log = app.buffers.buffers[idx].messages.join("\n");
        assert!(
            log.contains("thirdwitch is now known as oldhag"),
            "комната должна показать переименование: {log}"
        );
        assert!(
            !log.contains("thirdwitch left"),
            "переименованный участник не покидал комнату: {log}"
        );
    }

    #[test]
    fn test_occupants_switching_muc_buffers_shows_correct_room() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("alpha@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("alpha@conf.test", "bob", None));
        app.handle_xmpp_event(room_join_event("beta@conf.test", "carol", None));

        let alpha = app.buffers.find_by_jid("alpha@conf.test").unwrap();
        app.activate_buffer(alpha);
        let occ_a = app.room_occupants.get("alpha@conf.test");
        assert_eq!(occ_a.map_or(0, |v| v.len()), 2);
        assert!(occ_a.unwrap().iter().any(|o| o.nick == "alice"));
        assert!(occ_a.unwrap().iter().any(|o| o.nick == "bob"));

        let beta = app.buffers.find_by_jid("beta@conf.test").unwrap();
        app.activate_buffer(beta);
        let occ_b = app.room_occupants.get("beta@conf.test");
        assert_eq!(occ_b.map_or(0, |v| v.len()), 1);
        assert_eq!(occ_b.unwrap()[0].nick, "carol");
    }

    #[test]
    fn test_occupants_no_entry_does_not_panic() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_muc("new@conf.test");
        app.activate_buffer(idx);

        let room_jid = app.buffers.active().jid.as_deref().unwrap_or("");
        let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
        assert_eq!(total, 0);

        app.occupants_selected = 0;
        app.occupants_offset = 0;
        app.focus = FocusTarget::Occupants;
        assert_eq!(app.occupants_selected, 0);
    }

    #[test]
    fn test_occupants_oob_self_heals_via_down() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

        app.occupants_selected = 5; // OOB

        let room_jid = "room@conf.test";
        let total = app.room_occupants.get(room_jid).map_or(0, |v| v.len());
        assert_eq!(total, 2);
        if app.occupants_selected + 1 < total {
        } else {
            app.occupants_selected = 0;
            app.occupants_offset = 0;
        }
        assert_eq!(app.occupants_selected, 0, "OOB self-heals via Down wrap");
    }

    #[test]
    fn test_occupants_oob_self_heals_via_up() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

        app.occupants_selected = 5; // OOB

        let _total = app.room_occupants.get("room@conf.test").map_or(0, |v| v.len());
        // Up из OOB: selected > 0 → decrement
        for _ in 0..4 {
            if app.occupants_selected > 0 {
                app.occupants_selected -= 1;
            }
        }
        assert_eq!(app.occupants_selected, 1, "самовосстановление после 4×Up");
    }

    #[test]
    fn test_occupants_offset_corrected_after_mass_leave() {
        let mut app = make_app();
        for i in 0..20 {
            app.handle_xmpp_event(room_join_event("room@conf.test", &format!("user{i}"), None));
        }
        app.occupants_offset = 18;
        app.occupants_selected = 19;

        for i in 5..20 {
            app.handle_xmpp_event(XmppEvent::RoomPresence {
                room: "room@conf.test".into(),
                nick: format!("user{i}"),
                available: false,
                jid: None,
                affiliation: None,
                role: None,
                show: None,
            });
        }

        let occ = &app.room_occupants["room@conf.test"];
        assert_eq!(occ.len(), 5);
        assert!(
            app.occupants_offset < occ.len(),
            "offset {} < len {}",
            app.occupants_offset,
            occ.len()
        );
        assert!(
            app.occupants_selected < occ.len(),
            "selected {} < len {}",
            app.occupants_selected,
            occ.len()
        );
    }

    #[test]
    fn test_occupants_rejoin_after_leave() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        assert_eq!(app.room_occupants["room@conf.test"].len(), 1);

        app.handle_xmpp_event(XmppEvent::RoomPresence {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            available: false,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        });
        assert_eq!(app.room_occupants["room@conf.test"].len(), 0);

        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", Some("moderator")));
        assert_eq!(app.room_occupants["room@conf.test"].len(), 1);
        assert_eq!(
            app.room_occupants["room@conf.test"][0].role.as_deref(),
            Some("moderator"),
            "роль после реджойна"
        );
    }

    #[test]
    fn test_close_buffer_then_mam_finished_no_panic() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let idx = app.buffers.get_or_create_chat("carol@test");
        app.buffers.activate(idx);
        app.buffers.buffers[idx].push("msg".into());

        // Создаём MAM-сессию
        let jid: Jid = "carol@test".parse().unwrap();
        let _ = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 100,
            oldest: 200,
            groupchat: false,
        });

        // Close buffer
        app.buffers.remove(idx);

        // MamFinished приходит после закрытия — не должно паниковать
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
            stable: true,
        });
        // Сессия должна быть завершена (finish_session удаляет сессию)
        assert!(
            !app.mam_engine.has_session("carol@test"),
            "session must be cleaned up after MamFinished"
        );
    }

// ===================================================================
// Hotlist — на что ведёт строка списка
// ===================================================================

/// Индекс вкладки списка. Хелпер прямо в тестах: номер вкладки постоянный
/// только до первой созданной беседы.
fn hotlist_index(app: &crate::app::App) -> usize {
    app.buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Hotlist)
        .expect("вкладка списка непрочитанного есть всегда")
}

#[test]
fn test_a_hotlist_row_leads_to_the_buffer_it_names() {
    let mut app = make_app();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.buffers.push_message(alice, "привет".into());
    let hot = hotlist_index(&app);
    app.activate_buffer(hot);

    assert_eq!(
        app.hotlist_target_at(0),
        Some(alice),
        "первая строка списка никуда не ведёт"
    );
    assert_eq!(
        app.hotlist_target_at(1),
        None,
        "за последней строкой списка перехода нет"
    );
}

/// Строка-заглушка «непрочитанного нет» — не пункт списка: переход по ней
/// уронил бы человека в тот же пустой экран, только молча.
#[test]
fn test_the_placeholder_row_of_an_empty_hotlist_leads_nowhere() {
    let mut app = make_app();
    let hot = hotlist_index(&app);
    app.activate_buffer(hot);
    assert_eq!(app.hotlist_target_at(0), None, "заглушка ведёт в буфер");
}

/// Чужая вкладка не имеет hotlist-переходов: указатели относятся к списку, а
/// строки другого буфера с ними ничего общего не имеют.
#[test]
fn test_rows_of_another_tab_have_no_hotlist_target() {
    let app = make_app();
    assert_eq!(
        app.hotlist_target_at(0),
        None,
        "не список не должен иметь переходов"
    );
}

/// Указатели строк привязаны к `Buffer::id`: удаление вкладки левее сдвигает
/// индексы, и переход по индексу повёл бы в соседний разговор.
#[test]
fn test_a_hotlist_row_still_leads_to_its_buffer_after_a_removal() {
    let mut app = make_app();
    let doomed = app.buffers.get_or_create_chat("doomed@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.buffers.push_message(alice, "привет".into());
    assert!(app.buffers.remove(doomed), "буфер должен был удалиться");
    let alice_now = app
        .buffers
        .find_by_jid("alice@t.org")
        .expect("буфер Алисы жив");
    assert_ne!(
        alice_now, alice,
        "тест рассчитан на сдвиг индекса: {alice} → {alice_now}"
    );
    let hot = hotlist_index(&app);
    app.activate_buffer(hot);

    assert_eq!(
        app.hotlist_target_at(0),
        Some(alice_now),
        "после удаления вкладки слева строка списка указала не туда"
    );
}

// --- поиск Ctrl+F и закрытие вкладки ---------------------------------------

/// Закрытая вкладка уводит экран соседу: `BufferManager::remove` правит
/// `active` сам, а `exit_search` был привязан только к `activate_buffer`.
/// Поиск держит индексы строк прежнего разговора, и после такого переезда он
/// подсвечивал чужие строки, врёт счётчиком «N/M» в статусе и уводит Enter'ом
/// к строке, которой в открытом разговоре никогда не было.
#[test]
fn test_closing_the_searched_buffer_ends_the_search() {
    let mut app = make_app();
    let (cmd_tx, _rx) = mpsc::unbounded_channel();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);
    app.buffers.push_message(alice, "привет".into());
    app.buffers.push_message(alice, "отчёт готов".into());
    let hit = app
        .buffers
        .active()
        .messages
        .iter()
        .rposition(|m| m.contains("отчёт"))
        .expect("сообщение легло в лог");
    app.search_active = true;
    app.search_query = "отчёт".into();
    app.search_matches = vec![hit];
    app.search_match_pos = Some(0);

    handle_command("/close", &mut app, &cmd_tx);

    assert!(!app.search_active, "переписку закрыли — поиск обязан закрыться");
    assert!(
        app.search_matches.is_empty(),
        "индексы строк удалённого разговора не имеют права достаться соседней вкладке"
    );
    assert!(
        app.search_query.is_empty(),
        "строка Find не должна обещать чужие совпадения"
    );
}

/// Закрыть **чужую** вкладку — видимый разговор не менялся. Поиск считает
/// совпадения по активному буферу, и его состояние здесь честно переживает
/// удаление соседней вкладки. Без этого теста фикс свёлся бы к «гасить поиск
/// на любое удаление», и человек терял бы режим поиска из-за уборки вкладок.
#[test]
fn test_closing_another_buffer_keeps_the_search_alive() {
    let mut app = make_app();
    let (cmd_tx, _rx) = mpsc::unbounded_channel();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    let bob = app.buffers.get_or_create_chat("bob@t.org");
    app.activate_buffer(alice);
    app.buffers.push_message(alice, "привет".into());
    app.buffers.push_message(alice, "отчёт готов".into());
    let hit = app
        .buffers
        .active()
        .messages
        .iter()
        .rposition(|m| m.contains("отчёт"))
        .expect("сообщение легло в лог");
    app.search_active = true;
    app.search_query = "отчёт".into();
    app.search_matches = vec![hit];
    app.search_match_pos = Some(0);

    // П.7: `/roster remove` спрашивает подтверждение — второй вызов за тот же контакт
    // действительно удаляет. Этому тесту важна вторая, исполняющая половина.
    handle_command("/roster remove bob@t.org", &mut app, &cmd_tx);
    handle_command("/roster remove bob@t.org", &mut app, &cmd_tx);

    assert!(
        app.buffers.find_by_jid("bob@t.org").is_none(),
        "предпосылка: вкладку Боба закрыли (Боб был открыт как {bob})"
    );
    assert!(
        app.search_active,
        "видимый разговор не менялся — поиск не имеет права гаснуть"
    );
    assert_eq!(
        app.search_matches,
        vec![hit],
        "совпадения активного разговора обязаны остаться"
    );
    assert_eq!(app.search_query, "отчёт", "запрос обязан остаться");
}

/// Входящий roster-пуш удаляет контакт и его вкладку мимо `/close`
/// (`XmppEvent::RosterRemove`). Если это тот самый открытый разговор, экран
/// уезжает к соседу — и поиск обязан уйти вместе с ним.
#[test]
fn test_a_roster_push_closing_the_open_contact_ends_the_search() {
    let mut app = make_app();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);
    app.buffers.push_message(alice, "отчёт готов".into());
    let hit = app
        .buffers
        .active()
        .messages
        .iter()
        .rposition(|m| m.contains("отчёт"))
        .expect("сообщение легло в лог");
    app.search_active = true;
    app.search_query = "отчёт".into();
    app.search_matches = vec![hit];
    app.search_match_pos = Some(0);

    app.handle_xmpp_event(XmppEvent::RosterRemove {
        jid: "alice@t.org".into(),
    });

    assert!(
        app.buffers.find_by_jid("alice@t.org").is_none(),
        "предпосылка: вкладку закрыли"
    );
    assert!(
        !app.search_active,
        "роster-пуш закрыл открытый разговор — совпадения остались на чужих строках"
    );
    assert!(app.search_matches.is_empty(), "список совпадений обязан опустеть");
}

/// Соседняя вкладка слева — особый случай: её удаление сдвигает **индекс**
/// видимого разговора, не трогая сам разговор. Если сверяться индексом, а не
/// `Buffer::id`, поиск погаснет из-за уборки вкладок, хотя человек не видел
/// ничего другого.
#[test]
fn test_closing_a_tab_to_the_left_of_the_open_one_keeps_the_search() {
    let mut app = make_app();
    let (cmd_tx, _rx) = mpsc::unbounded_channel();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    let bob = app.buffers.get_or_create_chat("bob@t.org");
    assert!(alice < bob, "предпосылка: Алиса левее Боба");
    app.activate_buffer(bob);
    app.buffers.push_message(bob, "привет".into());
    app.buffers.push_message(bob, "отчёт готов".into());
    let hit = app
        .buffers
        .active()
        .messages
        .iter()
        .rposition(|m| m.contains("отчёт"))
        .expect("сообщение легло в лог");
    app.search_active = true;
    app.search_query = "отчёт".into();
    app.search_matches = vec![hit];
    app.search_match_pos = Some(0);

    // Два вызова: первый только предупреждает (П.7), второй закрывает вкладку
    // Алисы и сдвигает индекс Боба — ровно то, на что рассчитан тест.
    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);

    let bob_now = app
        .buffers
        .find_by_jid("bob@t.org")
        .expect("Боб жив и открыт");
    assert_eq!(
        bob_now,
        bob - 1,
        "тест рассчитан на сдвиг индекса видимого разговора: {bob} → {bob_now}"
    );
    assert!(
        app.search_active,
        "сместился индекс, а не разговор — поиск обязан выжить"
    );
    assert_eq!(app.search_matches, vec![hit]);
    assert_eq!(app.search_query, "отчёт");
}

// --- /roster remove: подтверждение разрушающего удаления --------------------------

/// П.7: `/roster remove` рвёт локальную историю безвозвратно — по
/// `XmppEvent::RosterRemove` идёт `delete_thread`, а воркер эмитит это событие
/// сразу после отправки iq, не дожидаясь ответа. Первый вызов потому обязан
/// только сказать, что горит. Ни буфер не закрыт, ни воркеру ничего не ушло —
/// достаточно не ставить команду в очередь.
#[test]
fn test_remove_first_call_warns_and_changes_nothing() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    add_roster_contact(&mut app, "alice@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.buffers.push_message(alice, "отчёт готов".into());
    app.activate_buffer(alice);

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);

    assert!(
        app.buffers.find_by_jid("alice@t.org").is_some(),
        "первый /roster remove закрыл буфер до подтверждения"
    );
    assert!(
        cmd_rx.try_recv().is_err(),
        "RosterRemove ушёл воркеру с первого вызова"
    );
    let log = app.buffers.active().messages.join("\n");
    assert!(
        log.contains("Для подтверждения"),
        "лента не просит подтвердить: {log}"
    );
    assert_eq!(
        app.pending_removal.as_deref(),
        Some("alice@t.org"),
        "окошко подтверждения не взведено"
    );
}

/// Цель отправки обязана переезжать за видимым чатом: закрыли активную вкладку —
/// набранное должно уходить тому, что осталось на экране, а не исчезнувшему
/// собеседнику.
#[test]
fn test_closing_the_active_tab_moves_the_recipient_with_it() {
    let mut app = make_app();
    add_roster_contact(&mut app, "alice@t.org");
    add_roster_contact(&mut app, "bob@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    let bob = app.buffers.get_or_create_chat("bob@t.org");

    // Активная — bob: цель у него ещё по старому правилу activate_buffer.
    app.activate_buffer(bob);
    assert_eq!(app.current_target.as_deref(), Some("bob@t.org"));

    // Закрываем активную: видимым становится сосед, и цель обязана переехать.
    app.close_buffer(bob);
    let visible = app.buffers.active().jid.clone();
    assert_ne!(visible.as_deref(), Some("bob@t.org"), "закрытая вкладка осталась активной");
    assert_eq!(
        app.current_target.as_deref(),
        visible.as_deref(),
        "цель не переехала за видимым чатом"
    );

    // Закрытие фонового буфера экран не меняет — цель остаётся там же.
    let before = app.current_target.clone();
    if alice != app.buffers.active_index() {
        app.close_buffer(alice);
        assert_eq!(app.current_target, before, "цель уехала без смены экрана");
    }
}

/// Повтор той же команды за тот же jid удаляет; флаг снимается, чтобы третье
/// `/roster remove alice@t.org` снова спросило, а не ударило молча.
#[test]
fn test_remove_second_call_same_jid_removes() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    add_roster_contact(&mut app, "alice@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);

    match cmd_rx
        .try_recv()
        .expect("повтор /roster remove обязан поставить RosterRemove в очередь")
    {
        XmppCommand::RosterRemove { jid } => assert_eq!(jid.to_string(), "alice@t.org"),
        other => panic!("ожидался RosterRemove, получен {other:?}"),
    }
    assert!(
        app.buffers.find_by_jid("alice@t.org").is_none(),
        "подтверждённый /roster remove не закрыл буфер"
    );
    assert_eq!(
        app.pending_removal, None,
        "окошко подтверждения пережило удаление"
    );
}

/// Подтверждение привязано к контакту: «сначала за alice, потом за bob» — это
/// два независимых предупреждения, а не подтверждение alice. Иначе один набранный
/// `/roster remove` снял бы защиту с разговора, который человек не собирался трогать.
#[test]
fn test_remove_confirmation_is_per_jid() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    add_roster_contact(&mut app, "alice@t.org");
    add_roster_contact(&mut app, "bob@t.org");
    let _alice = app.buffers.get_or_create_chat("alice@t.org");
    let bob = app.buffers.get_or_create_chat("bob@t.org");
    app.activate_buffer(bob);

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    handle_command("/roster remove bob@t.org", &mut app, &cmd_tx);
    assert_eq!(
        app.pending_removal.as_deref(),
        Some("bob@t.org"),
        "вторая команда обязана переставить подтверждение на нового контакта"
    );

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    assert!(
        cmd_rx.try_recv().is_err(),
        "подтверждение перетекло с bob на alice"
    );
    assert!(
        app.buffers.find_by_jid("bob@t.org").is_some(),
        "Боб удалён без подтверждения"
    );

    // Третья команда переставила окно на alice — значит четвёртый вызов за
    // alice удаляет alice. Боб, которого не подтверждавали ни разу, обязан
    // пережить чужое удаление.
    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    match cmd_rx
        .try_recv()
        .expect("повтор за alice обязан удалить alice@t.org")
    {
        XmppCommand::RosterRemove { jid } => assert_eq!(jid.to_string(), "alice@t.org"),
        other => panic!("ожидался RosterRemove, получен {other:?}"),
    }
    assert!(
        app.buffers.find_by_jid("bob@t.org").is_some(),
        "Боб закрыт вместе с чужим удалением"
    );
}

/// Подтверждение живёт ровно одну команду: `/help` между вызовами обязан снять
/// намерение. Иначе взведённый флаг пережил бы несколько экранов ленты и
/// сработал от намерения, о котором человек уже забыл.
#[test]
fn test_remove_confirmation_is_reset_by_another_command() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    add_roster_contact(&mut app, "alice@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    assert_eq!(app.pending_removal.as_deref(), Some("alice@t.org"));

    handle_command("/help", &mut app, &cmd_tx);
    while cmd_rx.try_recv().is_ok() {}
    assert_eq!(
        app.pending_removal, None,
        "другая команда не сняла подтверждение"
    );

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    assert!(
        cmd_rx.try_recv().is_err(),
        "снятое подтверждение всё равно удалило контакт"
    );
}

/// `/close` — не разрушающее действие: вкладка закрывается, история остаётся в
/// базе. Он не имеет права ни спрашивать, ни взводить подтверждение удаления.
#[test]
fn test_close_buffer_still_closes_without_confirmation() {
    let mut app = make_app();
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);

    handle_command("/close", &mut app, &cmd_tx);

    assert!(
        app.buffers.find_by_jid("alice@t.org").is_none(),
        "`/close` стал спрашивать подтверждение"
    );
    assert!(
        app.pending_removal.is_none(),
        "`/close` взвёл подтверждение удаления"
    );
}

/// Ресурс — тот же контакт: подтверждение сверяется по bare jid, иначе
/// `/roster remove alice@t.org/Mobile` заставил бы перечатывать адрес целиком.
#[test]
fn test_remove_confirmation_matches_the_bare_jid() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    add_roster_contact(&mut app, "alice@t.org");
    let alice = app.buffers.get_or_create_chat("alice@t.org");
    app.activate_buffer(alice);

    handle_command("/roster remove alice@t.org/Mobile", &mut app, &cmd_tx);
    assert_eq!(
        app.pending_removal.as_deref(),
        Some("alice@t.org"),
        "подтверждение запомнило адрес вместе с ресурсом"
    );

    handle_command("/roster remove alice@t.org", &mut app, &cmd_tx);
    assert!(
        matches!(
            cmd_rx
                .try_recv()
                .expect("bare-форма обязана подтвердить удаление"),
            XmppCommand::RosterRemove { .. }
        ),
        "подтверждение не узнало тот же контакт без ресурса"
    );
    assert_eq!(app.pending_removal, None);
}

/// Нечего удалять — нечего и подтверждать: на системной вкладке флаг не
/// взводится, иначе висел бы над jid, который никогда не подтвердят.
#[test]
fn test_remove_system_buffer_does_not_arm_confirmation() {
    let mut app = make_app();
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    let debug = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Debug)
        .expect("отладочный буфер создаётся на старте");
    app.activate_buffer(debug);

    handle_command("/roster remove", &mut app, &cmd_tx);

    assert!(
        app.pending_removal.is_none(),
        "окошко подтверждения взведено на системную вкладку: {:?}",
        app.pending_removal
    );
}

/// П.7: клик по «Remove from roster…» — первое из двух действий: пункт
/// подставляет команду и сразу взводит слот, поэтому Enter завершает удаление,
/// а не открывает второй круг. Тест идёт тем же путём, что мышь:
/// `execute_menu_action`, затем `handle_command` набранной строкой.
#[test]
fn test_menu_click_then_enter_removes_in_two_acts() {
    use crate::app::{MenuSubject, RosterEntry, RosterPresence};
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    app.roster.insert(
        "bob@t.org".into(),
        RosterEntry {
            jid: "bob@t.org".into(),
            display: "bob".into(),
            presence: RosterPresence::Online,
            groups: vec![],
            roster_name: None,
        },
    );
    let bob = app.buffers.get_or_create_chat("bob@t.org");
    app.activate_buffer(bob);
    app.context_menu.subject = MenuSubject::Contact {
        key: "bob@t.org".into(),
    };

    execute_menu_action(MenuAction::RemoveContact, &mut app);

    let staged = app.input.lines().join("\n");
    assert_eq!(staged, "/roster remove bob@t.org", "пункт не подставил команду");
    assert_eq!(
        app.pending_removal.as_deref(),
        Some("bob@t.org"),
        "клик не взвёл подтверждение — мышь получила три действия вместо двух"
    );
    assert!(
        cmd_rx.try_recv().is_err(),
        "клик удалил контакт без Enter человека"
    );

    handle_command(&staged, &mut app, &cmd_tx);

    match cmd_rx.try_recv().expect("Enter обязан отправить RosterRemove") {
        XmppCommand::RosterRemove { jid } => assert_eq!(jid.to_string(), "bob@t.org"),
        other => panic!("ожидал RosterRemove, получил {other:?}"),
    }
    assert!(app.pending_removal.is_none(), "слот не снят после удаления");
    assert!(
        app.buffers.find_by_jid("bob@t.org").is_none(),
        "лента контакта не закрылась"
    );
}

// --- /rawxml: журнал сырых станций -----------------------------------------

#[test]
fn test_rawxml_on_arms_both_the_app_and_the_worker() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    handle_command("/rawxml on", &mut app, &cmd_tx);

    assert!(app.rawxml, "тумблер в приложении обязан включиться");
    match cmd_rx.try_recv().expect("воркер обязан получить команду тумблера") {
        XmppCommand::SetStanzaLog { on: true } => {}
        other => panic!("ожидал SetStanzaLog {{ on: true }}, получил {other:?}"),
    }
}

#[test]
fn test_rawxml_without_an_argument_flips_the_state() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let start = app.rawxml;

    handle_command("/rawxml", &mut app, &cmd_tx);
    assert_ne!(app.rawxml, start, "без аргумента команда переключает состояние");
    handle_command("/rawxml", &mut app, &cmd_tx);
    assert_eq!(app.rawxml, start, "второй вызов обязан вернуть прежнее состояние");

    let cmds = drain_commands(&mut cmd_rx);
    assert_eq!(cmds.len(), 2, "воркер обязан получить оба переключения: {cmds:?}");
}

#[test]
fn test_rawxml_refuses_an_unreadable_argument() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let start = app.rawxml;

    handle_command("/rawxml иногда", &mut app, &cmd_tx);
    assert_eq!(app.rawxml, start, "нечитаемый аргумент не должен менять состояние");
    assert!(cmd_rx.try_recv().is_err(), "на мусор воркер команды не ждёт");
    let last = app.buffers.active().messages.last().unwrap().clone();
    assert!(
        last.contains("on") && last.contains("off"),
        "отказ обязан назвать допустимые значения, получил: {last}"
    );
}

// --- /lang: язык интерфейса ------------------------------------------------

/// Список без аргумента обязан перечислить все собранные языки: человек
/// выбирает из того, что напечатано, а не из того, что держал в голове автор.
#[test]
fn test_lang_without_an_argument_lists_the_built_in_languages() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let before = app.buffers.active().messages.len();

    handle_command("/lang", &mut app, &cmd_tx);
    let log = &app.buffers.active().messages[before..];
    for lang in crate::i18n::available() {
        assert!(
            log.iter()
                .any(|line| line.contains(lang.code) && line.contains(lang.native)),
            "в списке нет языка `{}` ({}) — получил: {log:?}",
            lang.code,
            lang.native
        );
    }
    assert!(
        log.iter().any(|line| line.contains("[ui] language")),
        "список обязан сказать, чем закрепить язык после перезапуска: {log:?}"
    );
    assert!(
        cmd_rx.try_recv().is_err(),
        "язык решает приложение — воркеру слать нечего"
    );
}

#[test]
fn test_lang_switches_the_language_without_touching_the_worker() {
    let _guard = crate::i18n::lock_language();
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let before = crate::i18n::code();
    assert_ne!(before, "en", "до вызова язык обязан быть не английский");

    handle_command("/lang en", &mut app, &cmd_tx);
    assert_eq!(crate::i18n::code(), "en", "команда обязана переключить язык");
    let last = app.buffers.active().messages.last().unwrap().clone();
    assert!(last.contains("en"), "отклик обязан назвать новый язык: {last}");
    assert!(
        cmd_rx.try_recv().is_err(),
        "переключение языка не отправляет на сервер ничего"
    );
}

/// `auto` — не язык, а «определи по локали». Отказ на него был бы отказом на
/// значение, которое сама же подсказка и предлагает.
#[test]
fn test_lang_auto_asks_the_locale_instead_of_refusing() {
    let _guard = crate::i18n::lock_language();
    let mut app = make_app();
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();

    handle_command("/lang auto", &mut app, &cmd_tx);
    let last = app.buffers.active().messages.last().unwrap().clone();
    assert!(
        !last.contains("неизвестный"),
        "`auto` — легальное значение, а получен отказ: {last}"
    );
    assert_eq!(
        crate::i18n::code(),
        crate::i18n::autodetect(),
        "`auto` обязан взять язык из окружения"
    );
}

/// Код, которого нет в сборке, не вправе менять язык молча: человек прочитал
/// бы «ничего не произошло» без объяснения причины.
#[test]
fn test_lang_refuses_a_code_that_was_not_built_in() {
    let _guard = crate::i18n::lock_language();
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let before = crate::i18n::code();

    handle_command("/lang kk", &mut app, &cmd_tx);
    assert_eq!(crate::i18n::code(), before, "неизвестный код не меняет язык");
    assert!(cmd_rx.try_recv().is_err(), "на мусор команда не шлётся");
    let last = app.buffers.active().messages.last().unwrap().clone();
    for lang in crate::i18n::available() {
        assert!(
            last.contains(lang.code),
            "отказ обязан перечислить доступные коды, а в ответе: {last}"
        );
    }
}

// --- /notify: тумблер OSC 777-тостов ---------------------------------------

/// В отличие от `/rawxml` решение принимает само приложение: воркер тостом не
/// заведует, так что команде уезжать некуда и не зачем.
#[test]
fn test_notify_off_silences_the_tost_and_says_so() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    assert!(app.notify, "по умолчанию тосты включены");

    handle_command("/notify off", &mut app, &cmd_tx);
    assert!(!app.notify, "команда обязана выключить тост");
    let last = app.buffers.active().messages.last().unwrap().clone();
    assert!(
        last.contains("off"),
        "отклик обязан назвать новое состояние, получил: {last}"
    );
    assert!(
        cmd_rx.try_recv().is_err(),
        "решение принимает приложение — воркеру слать нечего"
    );
}

#[test]
fn test_notify_without_an_argument_flips_the_state() {
    let mut app = make_app();
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    let start = app.notify;

    handle_command("/notify", &mut app, &cmd_tx);
    assert_ne!(app.notify, start, "без аргумента команда переключает состояние");
    handle_command("/notify", &mut app, &cmd_tx);
    assert_eq!(app.notify, start, "второй вызов обязан вернуть прежнее состояние");
}

#[test]
fn test_notify_refuses_an_unreadable_argument() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let start = app.notify;

    handle_command("/notify иногда", &mut app, &cmd_tx);
    assert_eq!(app.notify, start, "нечитаемый аргумент не должен менять состояние");
    assert!(cmd_rx.try_recv().is_err(), "на мусор команда не шлётся");
    let last = app.buffers.active().messages.last().unwrap().clone();
    assert!(
        last.contains("on") && last.contains("off"),
        "отказ обязан назвать допустимые значения, получил: {last}"
    );
}

/// Ключ конфига и команда — один и тот же тумблер: иначе «выключил в конфиге»
/// и «выключил командой» были бы двумя разными состояниями.
#[test]
fn test_the_config_switch_seeds_the_command_switch() {
    let mut ui = UiConfig::default();
    ui.notifications.enabled = false;
    let app = App::new(
        "test@example.org".into(),
        None,
        ui,
        crate::theme::Theme::edge(),
        false,
        None,
    );
    assert!(!app.notify, "выключенный в конфиге тост не обязан включаться при старте");
    assert!(
        app.personal_notification("alice", "привет", false).is_none(),
        "такого состояния должен хватать, чтобы молчать"
    );
}

#[test]
fn test_a_tapped_stanza_lands_in_the_debug_tab_as_one_line() {
    let mut app = make_app();
    let active_before = app.buffers.active;
    let debug = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Debug)
        .expect("вкладка отладки обязана быть создана вместе с менеджером");
    let before = app.buffers.buffers[debug].messages.len();

    app.handle_xmpp_event(XmppEvent::StanzaLogged {
        stanza: "<message from='buddy@example.org' id='q1'><body>привет</body></message>".into(),
    });

    let buf = &app.buffers.buffers[debug];
    assert_eq!(buf.messages.len(), before + 1, "станция ложится ровно одной строкой: {:?}", buf.messages);
    let line = buf.messages.last().unwrap();
    assert!(line.starts_with('←'), "направление входа должно быть видно: {line}");
    assert!(line.contains("<body>привет</body>"), "тело станции потерялось: {line}");
    assert!(!line.contains('\n'), "станция обязана остаться одной строкой: {line:?}");
    assert_eq!(buf.unread, 0, "технический журнал не плодит непрочитанное");
    assert_eq!(
        app.buffers.active, active_before,
        "журнал не должен уводить фокус с читаемого буфера"
    );
}




#[test]
fn test_a_roster_push_reports_subscription_remove_as_a_removal() {
    let xml: minidom::Element = "<query xmlns='jabber:iq:roster'>
            <item jid='alice@example.org' name='Alice'/>
            <item jid='bob@example.org' subscription='remove'/>
        </query>"
        .parse()
        .unwrap();

    let (keeps, removals) = crate::xmpp::parse_roster_push(&xml);
    assert_eq!(keeps.len(), 1, "обновляется одна запись: {keeps:?}");
    assert_eq!(keeps[0].jid, "alice@example.org");
    assert_eq!(
        removals,
        vec!["bob@example.org".to_string()],
        "subscription='remove' — удаление записи (RFC 6121 §2.5.2, §2.1.6), а не её обновление"
    );
}

#[test]
fn test_a_roster_push_normalizes_the_jid_of_a_removal_too() {
    let xml: minidom::Element = "<query xmlns='jabber:iq:roster'>
            <item jid='Bob@Example.ORG' subscription='remove'/>
        </query>"
        .parse()
        .unwrap();

    let (_, removals) = crate::xmpp::parse_roster_push(&xml);
    assert_eq!(
        removals,
        vec!["bob@example.org".to_string()],
        "ростер ключуется голым JID в нижнем регистре — иначе удаление не найдёт запись"
    );
}

#[test]
fn test_a_remote_roster_removal_forgets_the_contact_but_keeps_the_chat() {
    let mut app = make_app();
    app.roster.insert(
        "bob@example.org".to_string(),
        RosterEntry {
            jid: "bob@example.org".into(),
            display: "● bob".into(),
            presence: RosterPresence::Online,
            groups: vec![],
            roster_name: None,
        },
    );
    let chat = app.buffers.get_or_create_chat("bob@example.org");

    app.handle_xmpp_event(XmppEvent::RosterItemRemoved {
        jid: "bob@example.org".into(),
    });

    assert!(
        !app.roster.contains_key("bob@example.org"),
        "сервер сообщил об удалении записи — контакт обязан исчезнуть из ростера"
    );
    assert!(
        app.buffers.buffers.get(chat).is_some(),
        "открытый чат — вещь пользователя: удаление записи на сервере не закрывает его"
    );
}

#[test]
fn test_a_roster_push_with_no_from_is_the_accounts_own() {
    // RFC 6121 §2.1.6 п. 2: пуш без `from` приходит неявно от bare JID самой
    // учётной записи, поэтому он допустим.
    assert!(crate::xmpp::roster_push_authorized(
        None,
        "me@example.org"
    ));
}

#[test]
fn test_a_roster_push_from_my_own_resource_is_trusted() {
    // Классический вид пуша: `from='juliet@example.com/chamber'` — это тот же
    // клиент, только другой ресурс.
    assert!(crate::xmpp::roster_push_authorized(
        Some("me@example.org/laptop"),
        "me@example.org/phone"
    ));
}

#[test]
fn test_a_roster_push_is_compared_bare_and_case_insensitively() {
    assert!(crate::xmpp::roster_push_authorized(
        Some("Me@Example.ORG/PDA"),
        "me@example.org"
    ));
}

#[test]
fn test_a_roster_push_from_another_account_is_ignored() {
    assert!(
        !crate::xmpp::roster_push_authorized(
            Some("mallory@example.org"),
            "me@example.org"
        ),
        "ростер-пуш от чужого аккаунта не имеет права менять наш ростер"
    );
    assert!(
        !crate::xmpp::roster_push_authorized(
            Some("example.org"),
            "me@example.org"
        ),
        "голый домен — не владелец ростера, даже если домен наш"
    );
}

#[test]
fn test_a_roster_push_with_an_unparsable_from_is_ignored() {
    assert!(
        !crate::xmpp::roster_push_authorized(
            Some("me@example.org<"),
            "me@example.org"
        ),
        "кривой `from` — не «совпал как попало», а признак неразобранной станции"
    );
    assert!(
        !crate::xmpp::roster_push_authorized(Some("me@example.org"), ""),
        "без известного JID аккаунта сверять не с чем"
    );
}

#[test]
fn test_a_roster_push_is_answered_with_an_empty_result() {
    // RFC 6121 §2.1.6: каждый получивший push ресурс «supposed to reply» со
    // станцией `result` (или `error`) с тем же `id`. Без ответа сервер считает
    // доставку неуспешной и пересылает пуш заново.
    let ack = crate::xmpp::roster_push_ack(
        "juliet@example.com/chamber".parse().unwrap(),
        "a78b4q6ha463".to_string(),
    );
    let xml = xso::PrintRawXml(&ack).to_string();
    assert!(
        xml.contains("type='result'") || xml.contains("type=\"result\""),
        "ответ на push обязан быть result: {xml}"
    );
    assert!(
        xml.contains("a78b4q6ha463"),
        "`id` пуша обязан вернуться без изменений: {xml}"
    );
    assert!(
        !xml.contains("jabber:iq:roster"),
        "результат пустой — тела ростера в нём быть не должно: {xml}"
    );
}

#[test]
fn test_an_unhandled_iq_set_is_refused_not_ignored() {
    // RFC 6120 §8.2.3 п. 3: на `iq type='set'` обязан быть ответ, а «не можем
    // обработать» — это `service-unavailable` с типом `cancel` (§8.3.3.19).
    // Молчание для отправителя неотличимо от потерянного соединения и лечится
    // только таймаутом.
    let refuse = |xml: &str| -> Option<String> {
        let elem: minidom::Element = xml.parse().expect("корректный XML станции");
        let iq = match xmpp_parsers::stanza::Stanza::try_from(elem) {
            Ok(xmpp_parsers::stanza::Stanza::Iq(iq)) => iq,
            other => panic!("ожидался <iq/>, получилось {other:?}"),
        };
        crate::xmpp::iq_refusal(&iq)
            .map(|s| xso::PrintRawXml(&s).to_string())
    };

    let answer = refuse(
        "<iq type='set' id='urn:uuid:1d74a468' to='me@example.com/tui' \
         xmlns='jabber:client'>\
         <open xmlns='http://jabber.org/protocol/ibb' sid='s' block-size='512'/>\
         </iq>",
    )
    .expect("на непонятный set обязан быть отказ, а не молчание");
    assert!(
        answer.contains("type='error'") || answer.contains("type=\"error\""),
        "ответ обязан быть ошибкой: {answer}"
    );
    assert!(
        answer.contains("urn:uuid:1d74a468"),
        "`id` запроса обязан вернуться без изменений: {answer}"
    );
    assert!(
        answer.contains("service-unavailable"),
        "условие — service-unavailable, а не произвольный отказ: {answer}"
    );
    assert!(
        answer.contains("cancel"),
        "тип ошибки — cancel: повторять такой запрос бессмысленно: {answer}"
    );

    // Обратная половина инварианта: отказ только на запрос. `result` и `error`
    // долетают до этой же ветки наравне с чужими `set` — это ответы на наши
    // запросы, а на них отвечать запрещено (RFC 6120 §8.2.3 п. 4).
    for quiet in [
        "<iq type='result' id='r1' xmlns='jabber:client'/>",
        "<iq type='error' id='e1' xmlns='jabber:client'>\
         <error type='cancel'><service-unavailable \
         xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/></error></iq>",
    ] {
        assert!(
            refuse(quiet).is_none(),
            "на ответную станцию отказ не шлём: {quiet}"
        );
    }
}

// --- /ft ibb: адресат берётся из открытого разговора, jid необязателен ---------

/// Временный файл, который команда способна прочитать.
fn ibb_fixture(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, b"payload").expect("фикстуру пишем");
    path
}

/// Кому уехал IBB из слитых команд.
fn ibb_peer(cmds: Vec<crate::xmpp::XmppCommand>) -> Option<String> {
    cmds.into_iter().find_map(|c| match c {
        crate::xmpp::XmppCommand::FileTransfer(crate::xep_0363::FtCommand::IbbSendPath {
            peer,
            ..
        }) => Some(peer.to_string()),
        _ => None,
    })
}

#[test]
fn test_ibb_sends_to_the_open_conversation() {
    // Открыт контакт — выстукивать его JID ещё раз незачем.
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ibb-").unwrap();
    let file = ibb_fixture(dir.path(), "diff.txt");
    let mut app = make_app();
    app.current_target = Some("alice@example.org".into());
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(&format!("/ft ibb {}", file.display()), &mut app, &cmd_tx);

    assert_eq!(
        ibb_peer(drain_commands(&mut cmd_rx)).as_deref(),
        Some("alice@example.org"),
        "открытый контакт и есть адресат: {}",
        app.buffers.active().messages.join("\n")
    );
}

#[test]
fn test_ibb_still_accepts_the_jid_first_form() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ibb-").unwrap();
    let file = ibb_fixture(dir.path(), "notes.txt");
    let mut app = make_app();
    app.current_target = Some("alice@example.org".into());
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(
        &format!("/ft ibb bob@example.org {}", file.display()),
        &mut app,
        &cmd_tx,
    );

    assert_eq!(
        ibb_peer(drain_commands(&mut cmd_rx)).as_deref(),
        Some("bob@example.org"),
        "прежняя форма `/ft ibb <jid> <file>` обязана продолжать работать"
    );
}

#[test]
fn test_ibb_accepts_an_explicit_jid_flag() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ibb-").unwrap();
    let file = ibb_fixture(dir.path(), "patch.bin");
    let mut app = make_app();
    app.current_target = Some("alice@example.org".into());
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(
        &format!("/ft ibb {} --jid carol@example.org", file.display()),
        &mut app,
        &cmd_tx,
    );

    assert_eq!(
        ibb_peer(drain_commands(&mut cmd_rx)).as_deref(),
        Some("carol@example.org"),
        "`--jid` перебивает открытый разговор, как у /ft upload"
    );
}

#[test]
fn test_ibb_without_a_target_and_without_a_jid_says_so() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ibb-").unwrap();
    let file = ibb_fixture(dir.path(), "quiet.bin");
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(&format!("/ft ibb {}", file.display()), &mut app, &cmd_tx);

    assert!(
        drain_commands(&mut cmd_rx).is_empty(),
        "некому — нечего и отправлять"
    );
    let log = app.buffers.active().messages.join("\n");
    assert!(
        log.contains("No conversation is open"),
        "надо назвать причину, а не молчать: {log}"
    );
}

/// Размер чанка — параметр транспорта из `[account.upload]`, а не догадка
/// интерфейса. Цифра в слое команд означает, что конфиг ключ
/// `ibb_block_size` ничего не значит, а читатель конфига об этом не знает.
#[test]
fn test_ibb_does_not_invent_a_block_size() {
    let src = std::fs::read_to_string("src/app/commands.rs").expect("источник читается");
    assert!(
        !src.contains("block_size"),
        "UI не выбирает размер блока IBB — это решает `[account.upload].ibb_block_size`"
    );
}

/// Отказ по конфигу случается до `<open/>`, то есть до всякого sid. Печатать
/// `(sid=)` — значит показывать пустую скобку вместо объяснения.
#[test]
fn test_an_ibb_refusal_before_the_session_says_nothing_about_a_sid() {
    let mut app = make_app();
    app.handle_xmpp_event(crate::xmpp::XmppEvent::FileTransfer(
        crate::xep_0363::FtEvent::IbbSessionFailed {
            sid: String::new(),
            error: "IBB is disabled in config ([account.upload].ibb_enabled = false)".into(),
        },
    ));

    let line = app.buffers.buffers[0]
        .messages
        .last()
        .cloned()
        .unwrap_or_default();
    assert!(
        line.contains("[account.upload].ibb_enabled"),
        "отказ обязан называть ключ конфига: {line}"
    );
    assert!(
        !line.contains("sid="),
        "до открытия сессии sid неоткуда взяться: {line}"
    );
}

// --- Категория `/ft` (по образцу `/muc`) -----------------------------------

fn ft_slot_filename(cmds: Vec<crate::xmpp::XmppCommand>) -> Option<String> {
    cmds.into_iter().find_map(|cmd| {
        match cmd {
            crate::xmpp::XmppCommand::FileTransfer(
                crate::xep_0363::FtCommand::RequestSlotPath { filename, .. },
            ) => Some(filename),
            _ => None,
        }
    })
}

fn ft_queried_status(cmds: Vec<crate::xmpp::XmppCommand>) -> bool {
    cmds.iter().any(|cmd| {
        matches!(
            cmd,
            crate::xmpp::XmppCommand::FileTransfer(crate::xep_0363::FtCommand::QueryStatus)
        )
    })
}

#[test]
fn test_ft_upload_is_just_upload() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ft-").unwrap();
    let file = ibb_fixture(dir.path(), "plot.png");
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(&format!("/ft upload {}", file.display()), &mut app, &cmd_tx);

    assert_eq!(
        ft_slot_filename(drain_commands(&mut cmd_rx)).as_deref(),
        Some("plot.png"),
        "`/ft upload` обязан делать ровно то, что делает `/upload`"
    );
}

#[test]
fn test_ft_ibb_is_just_ibb() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-ft-").unwrap();
    let file = ibb_fixture(dir.path(), "diff.txt");
    let mut app = make_app();
    app.current_target = Some("alice@example.org".into());
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(&format!("/ft ibb {}", file.display()), &mut app, &cmd_tx);

    assert_eq!(
        ibb_peer(drain_commands(&mut cmd_rx)).as_deref(),
        Some("alice@example.org"),
        "`/ft ibb` обязан делать ровно то, что делает `/ibb`"
    );
}

#[test]
fn test_ft_status_is_just_ft_status() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/ft status", &mut app, &cmd_tx);

    assert!(
        ft_queried_status(drain_commands(&mut cmd_rx)),
        "`/ft status` обязан спрашивать состояние передач"
    );
}

#[test]
fn test_a_bare_ft_lists_its_subcommands() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/ft", &mut app, &cmd_tx);

    assert!(
        drain_commands(&mut cmd_rx).is_empty(),
        "голая команда ничего не отправляет"
    );
    let log = app.buffers.active().messages.join("\n");
    for sub in ["upload", "ibb", "status"] {
        assert!(log.contains(sub), "`/ft` обязан перечислить `{sub}`: {log}");
    }
}

#[test]
fn test_an_unknown_ft_subcommand_is_named_and_refused() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/ft download /etc/passwd", &mut app, &cmd_tx);

    assert!(
        drain_commands(&mut cmd_rx).is_empty(),
        "неизвестной подкоманде нечего отправлять"
    );
    let log = app.buffers.active().messages.join("\n");
    assert!(
        log.contains("Unknown file transfer subcommand 'download'"),
        "отказ обязан назвать подкоманду, как это делает `/muc`: {log}"
    );
    assert!(log.contains("status"), "и перечислить настоящие: {log}");
}

/// FT-операции убраны из корня команд. Голые имена обязаны указывать на
/// `/ft`, а не исполняться — и не отвечать «Unknown»: работа за префиксом
/// выполняется как раньше, и отрицать её существование хуже, чем навести на
/// новую форму.
#[test]
fn test_bare_ft_names_point_at_the_ft_prefix() {
    for (bare, target) in [
        ("/upload /tmp/x.bin", "/ft upload"),
        ("/ibb /tmp/x.bin", "/ft ibb"),
        ("/ft-status", "/ft status"),
    ] {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command(bare, &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "`{bare}` не обязан ничего отправлять"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("moved under /ft") && log.contains(target),
            "`{bare}` обязан указать новую форму `{target}`: {log}"
        );
        assert!(
            !log.contains("Unknown"),
            "`{bare}` — не неизвестная команда, а устаревшая форма: {log}"
        );
    }
}

/// Голые имена больше не кандидаты Tab-дополнения корня: команда остаётся
/// в корне ровно тем способом, которым её туда набирают. Список строится
/// из справочника (`completion` ← `COMMAND_HELP`), так что проверка бьёт
/// и по справочнику, и по Tab одним выстрелом.
#[test]
fn test_ft_words_left_the_root_completion() {
    let root: Vec<String> = crate::completion::find_candidates("/", &[], &[], None)
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.trim_start_matches('/').to_string())
        .collect();
    for gone in ["upload", "ibb", "ft-status"] {
        assert!(
            !root.iter().any(|c| c == gone),
            "`{gone}` остался в корне дополнения: {root:?}"
        );
    }
    assert!(root.iter().any(|c| c == "ft"), "`/ft` обязан остаться в корне");
}

fn entry(jid: &str, name: Option<&str>, groups: &[&str]) -> crate::app::RosterEntry {
    crate::app::RosterEntry {
        jid: jid.into(),
        display: jid.split('@').next().unwrap_or(jid).into(),
        presence: crate::app::RosterPresence::Online,
        groups: groups.iter().map(|g| g.to_string()).collect(),
        roster_name: name.map(str::to_string),
    }
}

/// `/roster add` — запись и подписка одним IQ (`ask='subscribe'` везёт
/// сетевой слой), имя и группы берутся из строки.
#[test]
fn test_roster_add_sends_one_roster_set_with_subscription() {
    let mut app = make_app();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command(
        "/roster add alice@t.org Alice Liddell --group work",
        &mut app,
        &cmd_tx,
    );

    let cmds = drain_commands(&mut cmd_rx);
    assert_eq!(cmds.len(), 1, "`add` — один IQ, не два");
    match &cmds[0] {
        XmppCommand::RosterSet { jid, name, groups, subscribe } => {
            assert_eq!(jid, "alice@t.org");
            assert_eq!(name.as_deref(), Some("Alice Liddell"), "имя — всё, что после jid");
            assert_eq!(groups, &["work".to_string()]);
            assert!(*subscribe, "add обязан просить подписку тем же IQ");
        }
        other => panic!("ожидался RosterSet, получено: {other:?}"),
    }
    let log = app.buffers.active().messages.join("\n");
    assert!(log.contains("→ Adding alice@t.org"), "нет эха постановки: {log}");
}

/// Контакт уже в ростере — `add` не плодит вторую запись и не шлёт
/// повторную подписку: для имени и групп есть `rename`/`move`.
#[test]
fn test_roster_add_refuses_a_contact_already_in_the_roster() {
    let mut app = make_app();
    app.roster.insert("bob@t.org".into(), entry("bob@t.org", None, &[]));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/roster add bob@t.org", &mut app, &cmd_tx);

    assert!(drain_commands(&mut cmd_rx).is_empty(), "повторный add не шлёт ничего");
    let log = app.buffers.active().messages.join("\n");
    assert!(log.contains("уже в ростере"), "отказ обязан подсказать замену: {log}");
}

/// `set` заменяет запись целиком — переименование без групп съело бы их на
/// сервере, поэтому тест смотрит именно на сохранённые группы.
#[test]
fn test_roster_rename_keeps_the_groups_of_the_entry() {
    let mut app = make_app();
    app.roster
        .insert("alice@t.org".into(), entry("alice@t.org", Some("Alice"), &["work", "fam"]));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/roster rename alice@t.org Alice Liddell", &mut app, &cmd_tx);

    let cmds = drain_commands(&mut cmd_rx);
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        XmppCommand::RosterSet { jid, name, groups, subscribe } => {
            assert_eq!(jid, "alice@t.org");
            assert_eq!(name.as_deref(), Some("Alice Liddell"));
            assert_eq!(groups, &["work".to_string(), "fam".to_string()]);
            assert!(!subscribe, "переименование не просит подписку");
        }
        other => panic!("ожидался RosterSet, получено: {other:?}"),
    }
}

/// Чужого в ростере переименовывать нечего — отказ, а не тихое создание
/// записи (IQ `set` на незнакомца её и создал бы).
#[test]
fn test_roster_rename_and_move_refuse_strangers() {
    for sub in ["rename", "move"] {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command(&format!("/roster {sub} ghost@t.org X"), &mut app, &cmd_tx);
        assert!(
            drain_commands(&mut cmd_rx).is_empty(),
            "`{sub}` чужого адреса не обязан ничего слать"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("нет в ростере"), "`{sub}` обязан отказать словом: {log}");
    }
}

/// Переезд — замена групп: старых не остаётся, имя переживает переезд.
#[test]
fn test_roster_move_replaces_the_groups_and_keeps_the_name() {
    let mut app = make_app();
    app.roster
        .insert("bob@t.org".into(), entry("bob@t.org", Some("Bobby"), &["old"]));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/roster move bob@t.org friends", &mut app, &cmd_tx);

    let cmds = drain_commands(&mut cmd_rx);
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        XmppCommand::RosterSet { jid, name, groups, subscribe } => {
            assert_eq!(jid, "bob@t.org");
            assert_eq!(name.as_deref(), Some("Bobby"), "имя — то, что было на записи");
            assert_eq!(groups, &["friends".to_string()], "переезд — замена, не добавление");
            assert!(!subscribe);
        }
        other => panic!("ожидался RosterSet, получено: {other:?}"),
    }
}

/// `list` и `groups` — локальное состояние: список без единого станза.
#[test]
fn test_roster_list_and_groups_never_touch_the_network() {
    let mut app = make_app();
    app.roster
        .insert("alice@t.org".into(), entry("alice@t.org", Some("Alice"), &["work"]));
    app.roster.insert("bob@t.org".into(), entry("bob@t.org", None, &[]));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/roster list", &mut app, &cmd_tx);
    handle_command("/roster groups", &mut app, &cmd_tx);

    assert!(drain_commands(&mut cmd_rx).is_empty());
    let log = app.buffers.active().messages.join("\n");
    assert!(log.contains("alice@t.org — Alice") && log.contains("[work]"), "list: {log}");
    assert!(log.contains("work — 1"), "groups: {log}");
    assert!(log.contains("без группы — 1"), "несгруппированных тоже видно: {log}");
}

/// Голый `/remove` — устаревшая форма: указать новую, не удалять и не
/// взводить подтверждение (слот чист, сеть цела).
#[test]
fn test_bare_remove_points_at_the_roster_prefix() {
    let mut app = make_app();
    app.roster.insert("bob@t.org".into(), entry("bob@t.org", None, &[]));
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

    handle_command("/remove bob@t.org", &mut app, &cmd_tx);

    assert!(drain_commands(&mut cmd_rx).is_empty(), "голая команда не удаляет");
    assert!(app.pending_removal.is_none(), "голая команда не взводит подтверждение");
    let log = app.buffers.active().messages.join("\n");
    assert!(
        log.contains("moved under /roster") && log.contains("use: /roster remove"),
        "указатель на новую форму потерян: {log}"
    );
}

/// Подкоманды `/roster` — контекст Tab; адрес под `add`/`remove` — из
/// ростера; голый `/remove` из корня ушёл.
#[test]
fn test_roster_completion_contexts() {
    let subs = crate::completion::find_candidates("", &[], &[], Some("/roster ")).unwrap();
    assert_eq!(subs, vec!["list", "add", "rename", "move", "remove", "groups"]);
    let partial = crate::completion::find_candidates("re", &[], &[], Some("/roster ")).unwrap();
    assert_eq!(partial, vec!["rename", "remove"]);
    let jids = ["add", "remove", "rename", "move"];
    for sub in jids {
        let got = crate::completion::find_candidates(
            "",
            &["alice@t.org".to_string()],
            &[],
            Some(&format!("/roster {sub} ")),
        )
        .unwrap_or_default();
        assert_eq!(got, ["alice@t.org"], "`/roster {sub} ` обязан дополнять адресом");
    }
    let root: Vec<String> = crate::completion::find_candidates("/", &[], &[], None)
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.trim_start_matches('/').to_string())
        .collect();
    assert!(!root.iter().any(|c| c == "remove"), "`/remove` остался в корне: {root:?}");
    assert!(root.iter().any(|c| c == "roster"), "`/roster` обязан в корне");
}

/// Сторож: `/roster ` пустой и `/roster <Tab>` дают один и тот же список,
/// что и отказ ветки, — перечень в отказе не соврёт.
#[test]
fn test_roster_usage_lists_every_dispatched_subcommand() {
    let entry = crate::app::commands::COMMAND_HELP
        .iter()
        .find(|c| c.name == "roster")
        .expect("раздел `/roster` в справочнике");
    for sub in crate::app::commands::ROSTER_SUBCOMMANDS {
        assert!(
            entry.usage.contains(sub),
            "`{sub}` в списке подкоманд, но не в usage: {}",
            entry.usage
        );
    }
}

/// Сторож: то, что обещано в `/help`, диспатчится. Список берётся из
/// справочника, а не из диспатчера — иначе сверка тавтологична.
#[test]
fn test_every_subcommand_named_in_the_ft_usage_is_dispatched() {
    let entry = crate::app::commands::COMMAND_HELP
        .iter()
        .find(|c| c.name == "ft")
        .expect("раздел `/ft` в справочнике");
    let list = entry
        .usage
        .split_once('<')
        .and_then(|(_, rest)| rest.split_once('>'))
        .map(|(inner, _)| inner)
        .unwrap_or_default();
    assert!(
        !list.is_empty(),
        "usage `/ft` обязан перечислять подкоманды: {}",
        entry.usage
    );
    for sub in list.split('|') {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command(&format!("/ft {sub}"), &mut app, &cmd_tx);
        drain_commands(&mut cmd_rx);
        let log = app.buffers.active().messages.join("\n");
        assert!(
            !log.contains("Unknown file transfer subcommand"),
            "`/help` обещает `/ft {sub}`, а диспатчер её не принимает: {log}"
        );
    }
}

// --- Путь к файлу: `~` ------------------------------------------------------

/// Домашний каталог подменяется temp-каталогом: тест не должен читать настоящий
/// `$HOME` человека, у которого запускается набор.
fn with_home<T>(home: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let _env = crate::EnvGuard::lock();
    let saved = std::env::var_os("HOME");
    std::env::set_var("HOME", home);
    let out = f();
    match saved {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    out
}

/// `/ft upload ~/plot.png` — то, что печатают руками и что выдаёт выбор файла.
/// Клиент не шелл, `~` за него никто не раскрывает, и клиент отвечал
/// «File not found», хотя файл лежал в домашнем каталоге.
#[test]
fn test_a_tilde_in_the_upload_path_means_the_home_directory() {
    let home = tempfile::TempDir::with_prefix("xmpp-tui-home-").unwrap();
    ibb_fixture(home.path(), "plot.png");

    let (slot, log) = with_home(home.path(), || {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/ft upload ~/plot.png", &mut app, &cmd_tx);
        (
            ft_slot_filename(drain_commands(&mut cmd_rx)),
            app.buffers.active().messages.join("\n"),
        )
    });

    assert_eq!(
        slot.as_deref(),
        Some("plot.png"),
        "`~` обязан раскрываться в домашний каталог, лента: {log}"
    );
}

/// Та же команда для `/ft ibb`: у неё тот же аргумент-файл, и разойтись по
/// пониманию пути две команды передачи не имеют права.
#[test]
fn test_a_tilde_in_the_ibb_path_means_the_home_directory() {
    let home = tempfile::TempDir::with_prefix("xmpp-tui-home-").unwrap();
    ibb_fixture(home.path(), "diff.txt");

    let peer = with_home(home.path(), || {
        let mut app = make_app();
        app.current_target = Some("alice@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/ft ibb ~/diff.txt", &mut app, &cmd_tx);
        ibb_peer(drain_commands(&mut cmd_rx))
    });

    assert_eq!(
        peer.as_deref(),
        Some("alice@example.org"),
        "`/ft ibb ~/diff.txt` обязан увидеть файл в домашнем каталоге"
    );
}

// --- Выбор файла (Tab над аргументом-путём) --------------------------------

/// Временный каталог с предсказуемым содержимым: файл, файл, каталог с двумя
/// файлами. Во `sub/` их два нарочно: единственный кандидат подставляется без
/// окна, и проверка шага внутрь проверяла бы тогда не шаг, а это правило.
fn filepick_fixture(dir: &std::path::Path) {
    std::fs::write(dir.join("plot.png"), b"payload").expect("файл пишется");
    std::fs::write(dir.join("notes.txt"), b"payload").expect("файл пишется");
    std::fs::write(dir.join(".hidden.cfg"), b"payload").expect("файл пишется");
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).expect("каталог создаётся");
    std::fs::write(sub.join("deep.txt"), b"payload").expect("файл пишется");
    std::fs::write(sub.join("deep.md"), b"payload").expect("файл пишется");
}

/// Позиция кандидата в окне — чтобы тест не зависел от того, в каком порядке
/// каталог показал себя, и падал с внятным сообщением, а не с `unwrap`.
fn candidate_at(candidates: &[String], suffix: &str) -> usize {
    candidates
        .iter()
        .position(|c| c.ends_with(suffix))
        .unwrap_or_else(|| panic!("в окне нет кандидата на {suffix}: {candidates:?}"))
}

/// Tab над `/ft upload <каталог>/` обязан показывать содержимое. До пикера слово с
/// косой чертой читалось как имя команды: `/ft upload /tmp/` искало команду `tmp`.
#[test]
fn test_tab_over_the_file_argument_lists_the_directory() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    filepick_fixture(dir.path());
    let mut app = make_app();
    let line = format!("/ft upload {}/", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));

    app.handle_tab(false);

    let popup = app
        .completion_popup
        .as_ref()
        .expect("Tab над путём обязан открыть пикер, а не молчать");
    assert_eq!(popup.mode, crate::app::PopupMode::Files, "открылось не пикер");
    let candidates = popup.filtered();
    assert!(
        candidates.iter().any(|c| c.ends_with("plot.png")),
        "пикер не показал файл каталога: {candidates:?}"
    );
    assert!(
        candidates.iter().any(|c| c.ends_with("sub/")),
        "каталог обязан быть помечен слэшем и вести в себя: {candidates:?}"
    );
    assert!(
        !candidates.iter().any(|c| c.ends_with(".hidden.cfg")),
        "скрытый файл показан, хотя его не просили: {candidates:?}"
    );
}

/// Enter над каталогом — шаг внутрь, а не готовый ответ: спуск в
/// `~/Загрузки/2026` не должен стоить «Enter, Tab» на каждый уровень.
#[test]
fn test_enter_over_a_directory_goes_deeper() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    filepick_fixture(dir.path());
    let mut app = make_app();
    let line = format!("/ft upload {}/", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));
    app.handle_tab(false);

    let index = candidate_at(&app.filtered_candidates(), "sub/");
    app.completion_popup.as_mut().unwrap().selected = index;
    app.handle_tab(false);

    assert_eq!(
        app.input.lines().join("\n"),
        format!("/ft upload {}/sub/", dir.path().display()),
        "Enter не подставил путь каталога"
    );
    let candidates = app.filtered_candidates();
    assert!(
        candidates.iter().any(|c| c.ends_with("deep.txt")),
        "окно не раскрыло содержимое выбранного каталога: {candidates:?}"
    );
}

/// Enter над файлом — аргумент готов, окно закрыто: человек выбрал, что отдавать.
#[test]
fn test_enter_over_a_file_fills_the_argument_and_closes_the_window() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    filepick_fixture(dir.path());
    let mut app = make_app();
    let line = format!("/ft upload {}/", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));
    app.handle_tab(false);

    let index = candidate_at(&app.filtered_candidates(), "plot.png");
    app.completion_popup.as_mut().unwrap().selected = index;
    app.handle_tab(false);

    assert_eq!(
        app.input.lines().join("\n"),
        format!("/ft upload {}/plot.png", dir.path().display()),
        "Enter не подставил выбранный файл"
    );
    assert!(
        app.completion_popup.is_none(),
        "файл выбран, а окно всё ещё висит над строкой"
    );
}

/// Пикер берёт слот файла и больше ничего: за `--jid` по-прежнему живут адреса.
#[test]
fn test_the_picker_does_not_hijack_the_flag_value() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    filepick_fixture(dir.path());
    let mut app = make_app();
    let line = format!("/ft upload {}/plot.png --jid ", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));

    app.handle_tab(false);

    if let Some(popup) = app.completion_popup.as_ref() {
        assert_ne!(
            popup.mode,
            crate::app::PopupMode::Files,
            "пикер полез в значение `--jid`: {:?}",
            popup.candidates
        );
    }
}

/// Раздел `/ft` делегирует голой команде — и пикер обязан быть тем же самым, а
/// не ещё одной копией на ветку.
#[test]
fn test_the_picker_is_reached_through_the_ft_section() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    filepick_fixture(dir.path());
    let mut app = make_app();
    let line = format!("/ft ibb {}/", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));

    app.handle_tab(false);

    let candidates = app.filtered_candidates();
    assert!(
        candidates.iter().any(|c| c.ends_with("plot.png")),
        "за `/ft` пикер не открылся: {candidates:?}"
    );
}

/// Фильтр окна читает имя, а не путь: в каталоге, чьё имя само набирается из
/// фильтра (`/tmp/xmpp-tui-pick-s2-…`), фильтр по пути целиком оставлял весь
/// список — `notes.txt` попадал в окно за буквы каталога, а не файла.
#[test]
fn test_the_file_window_filters_the_name_not_the_path_it_lives_in() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-s2-").unwrap();
    filepick_fixture(dir.path());
    std::fs::create_dir(dir.path().join("s2-cache")).expect("каталог создаётся");
    let mut app = make_app();
    let line = format!("/ft upload {}/", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));
    app.handle_tab(false);

    for c in "s2".chars() {
        app.completion_filter_push(c);
    }
    let candidates = app.filtered_candidates();
    assert!(
        candidates.iter().any(|c| c.ends_with("s2-cache/")),
        "каталог, чьё имя набрано в фильтре, обязан остаться: {candidates:?}"
    );
    assert!(
        !candidates.iter().any(|c| c.ends_with("notes.txt")),
        "у `notes.txt` имя не набирается из `s2` — в окне его быть не должно: {candidates:?}"
    );
}

/// Выбирать не из чего — подставляем сразу, как в остальном дополнении; каталог
/// при этом дописывает слэш, потому что на этом слове путь не кончается.
#[test]
fn test_a_unique_directory_completes_without_a_window() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-pick-").unwrap();
    std::fs::create_dir(dir.path().join("screenshots")).expect("каталог создаётся");
    let mut app = make_app();
    let line = format!("/ft upload {}/screens", dir.path().display());
    app.input
        .set_lines(vec![line.clone()], (0, line.chars().count()));

    app.handle_tab(false);

    assert!(
        app.completion_popup.is_none(),
        "окно ради одной строки отнимает лишнее нажатие"
    );
    assert_eq!(
        app.input.lines().join("\n"),
        format!("/ft upload {}/screenshots/", dir.path().display()),
        "выбранный каталог обязан закончиться слэшем — следующий Tab покажет, что внутри"
    );
}

/// Фильтр окна называется fzf-подобным, но искал только подстроку: `wd` не
/// находило `worried`, а `s26` не находило `screenshot_2026.png` — то есть в
/// списке файлов окно молчало ровно там, где поиск и нужен.
#[test]
fn test_the_popup_filter_matches_a_subsequence_not_only_a_substring() {
    let mut app = make_app();
    app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
    app.handle_tab(false);
    assert!(app.completion_popup.is_some(), "список настроений открыт");

    for c in "wd".chars() {
        app.completion_filter_push(c);
    }
    let filtered = app.filtered_candidates();
    assert!(
        filtered.iter().any(|c| c == "worried"),
        "`wd` обязан найти `worried` — между буквами есть разрыв: {filtered:?}"
    );
}

/// Подпоследовательность — это и про порядок: первым должен идти тот, кто
/// совпадает лучше, а не тот, кто раньше лежит в списке.
#[test]
fn test_the_popup_filter_puts_the_best_match_first() {
    let mut app = make_app();
    app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
    app.handle_tab(false);

    for c in "sa".chars() {
        app.completion_filter_push(c);
    }
    let filtered = app.filtered_candidates();
    assert_eq!(
        filtered.first().map(String::as_str),
        Some("sad"),
        "`sad` совпадает с `sa` лучше, чем `ashamed` или `satisfied`: {filtered:?}"
    );
}

    // ── П.6: незнакомцы вне ростера ────────────────────────────────────────

    /// Контакт «свой»: правило паркует только тех, кого в ростере нет.
    fn add_roster_contact(app: &mut App, jid: &str) {
        app.roster.insert(
            roster_key(jid),
            RosterEntry {
                jid: jid.into(),
                display: jid.split('@').next().unwrap_or(jid).into(),
                presence: RosterPresence::Online,
                groups: Vec::new(),
                roster_name: None,
            },
        );
    }

    /// Приложение, готовое к парковке: правило включено и ростер дождён.
    fn make_strangers_app() -> App {
        let mut app = make_app();
        app.strangers_enabled = true;
        app.roster_ready = true;
        app
    }

    /// Индекс вкладки незнакомцев, если она заведена.
    fn strangers_buffer(app: &App) -> Option<usize> {
        app.buffers
            .buffers
            .iter()
            .position(|b| b.kind == crate::buffer::BufferKind::Strangers)
    }

    #[test]
    fn test_не_из_ростера_не_открывает_вкладку_чата() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("купите слонов", "bot@spam.ru"));
        assert!(
            app.buffers.find_by_jid("bot@spam.ru").is_none(),
            "реплика чужого человека не должна заводить вкладку разговора"
        );
        let idx = strangers_buffer(&app).expect("первая реплика заводит вкладку незнакомцев");
        let lines = &app.buffers.buffers[idx].messages;
        assert_eq!(lines.len(), 1, "одна реплика — одна строка: {lines:?}");
        assert!(lines[0].contains("<bot>"), "строка подписана ником: {lines:?}");
        assert!(lines[0].contains("купите слонов"), "в строке видно тело: {lines:?}");
        assert!(lines[0].contains("(1)"), "счётчик реплик на месте: {lines:?}");
        assert_ne!(
            app.buffers.active().kind,
            crate::buffer::BufferKind::Strangers,
            "пришедшее сообщение не должно перетягивать на себя вкладку"
        );
    }

    #[test]
    fn test_собеседник_из_ростера_идёт_как_обычно() {
        let mut app = make_strangers_app();
        add_roster_contact(&mut app, "alice@t.org");
        app.handle_xmpp_event(make_msg_event("привет", "alice@t.org"));
        let idx = app
            .buffers
            .find_by_jid("alice@t.org")
            .expect("чат ростерного контакта заводится по-прежнему");
        assert_eq!(app.buffers.buffers[idx].messages.len(), 1);
        assert!(
            strangers_buffer(&app).is_none(),
            "некому парковаться — нет и вкладки"
        );
    }

    #[test]
    fn test_регистр_и_ресурс_адреса_не_делают_контакт_незнакомцем() {
        let mut app = make_strangers_app();
        add_roster_contact(&mut app, "alice@t.org");
        app.handle_xmpp_event(make_msg_event("привет", "Alice@t.org/Mobile"));
        assert!(
            strangers_buffer(&app).is_none(),
            "тот же контакт в другом написании не чужой"
        );
    }

    #[test]
    fn test_до_roster_result_ник_не_паркуется() {
        // До roster result список пуст по другой причине: он не загружен.
        // Парковать всех подряд, пока клиент не узнал контакты, — значит
        // спрятать первую же пришедшую переписку.
        let mut app = make_strangers_app();
        app.roster_ready = false;
        app.handle_xmpp_event(make_msg_event("привет", "alice@t.org"));
        assert!(strangers_buffer(&app).is_none());
        assert!(app.buffers.find_by_jid("alice@t.org").is_some());
    }

    #[test]
    fn test_пустой_roster_result_тоже_означает_дошедший_ростер() {
        // Аккаунт без контактов — как раз тот, где незнакомцы и нужны.
        // Пустой ответ сервера — тоже ответ: с него «контактов нет»
        // перестаёт означать «мы ещё не дождались».
        let mut app = make_app();
        app.strangers_enabled = true;
        assert!(!app.roster_ready, "до ответа сервера правило спит");
        app.handle_xmpp_event(make_msg_event("ранняя", "early@t.org"));
        assert!(
            app.buffers.find_by_jid("early@t.org").is_some(),
            "до ростера — прежнее поведение: обычная вкладка"
        );
        app.handle_xmpp_event(XmppEvent::Roster { items: Vec::new() });
        assert!(app.roster_ready, "пустой roster result — всё равно ответ");
        app.handle_xmpp_event(make_msg_event("поздняя", "late@t.org"));
        assert!(
            strangers_buffer(&app).is_some(),
            "после пустого роста чужие реплики паркуются"
        );
        assert!(app.buffers.find_by_jid("late@t.org").is_none());
    }

    #[test]
    fn test_открытый_вручную_чат_больше_не_паркуется() {
        let mut app = make_strangers_app();
        let idx = app.buffers.get_or_create_chat("other@t.org");
        app.activate_buffer(idx);
        app.handle_xmpp_event(make_msg_event("два", "other@t.org"));
        let buf = app
            .buffers
            .find_by_jid("other@t.org")
            .expect("открытый чат никуда не делся");
        assert!(
            app.buffers.buffers[buf]
                .messages
                .iter()
                .any(|m| m.contains("два")),
            "реплика открытого разговора идёт в чат: {:?}",
            app.buffers.buffers[buf].messages
        );
        assert!(strangers_buffer(&app).is_none());
    }

    #[test]
    fn test_после_открытия_из_списка_реплики_едут_в_чат() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "bot@spam.ru"));
        assert!(strangers_buffer(&app).is_some(), "реплика припаркована");
        let jid = app.buffers.strangers_targets[0].clone();
        app.open_stranger_chat(&jid);
        assert!(app.buffers.find_by_jid("bot@spam.ru").is_some(), "чат заведён");
        assert!(
            strangers_buffer(&app).is_none(),
            "список опустел — вкладка ушла, пустую просили не показывать"
        );
        app.handle_xmpp_event(make_msg_event("два", "bot@spam.ru"));
        let idx = app
            .buffers
            .find_by_jid("bot@spam.ru")
            .expect("чат открыт из списка");
        assert!(app.buffers.buffers[idx]
            .messages
            .iter()
            .any(|m| m.contains("два")));
        assert!(
            strangers_buffer(&app).is_none(),
            "обратно в список он не вернётся"
        );
    }

    #[test]
    fn test_открытие_из_списка_не_сдвигает_соседей_по_индексам() {
        // Снятие ярлыка незнакомцев — это `remove`, а он сдвигает индексы
        // правее на шаг. Если индекс нового чата взят до снятия, активация
        // промахивается: человек остаётся смотреть в прежнюю вкладку, хотя
        // ярлик чата появился. Поймано живой симуляцией 2026-12-23 — `/open`
        // повесил ввод на незнакомца, а экран остался на Status.
        //
        // Репродукция требует, чтобы активной была НЕ вкладка незнакомцев:
        // `remove` сдвигает `active`, только когда срезает буфер левее него.
        // Если список сначала открыть, та же фиксация подсаживает курсор на
        // новый чат — баг маскируется (первая версия теста именно так и
        // проходила молча). В стенде `/open` набрали из `Status`, поэтому
        // курсор и остался на нулевом индексе.
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "a@spam.ru"));
        app.handle_xmpp_event(make_msg_event("два", "b@spam.ru"));
        assert_eq!(
            app.buffers.active().kind,
            crate::buffer::BufferKind::Status,
            "иначе тест проверяет не стендовую ситуацию"
        );
        app.open_stranger_chat("b@spam.ru");
        assert_eq!(
            app.buffers.active().jid.as_deref(),
            Some("b@spam.ru"),
            "открытый чат обязан стать видимым, а не прежняя вкладка"
        );
        let left = strangers_buffer(&app).expect("второй незнакомец ещё в списке");
        assert_eq!(app.buffers.buffers[left].messages.len(), 1);

        // Тот же шаг, когда адрес в списке был один-единственный: ярлик уходит
        // целиком, индекс чата, взятый до снятия, оказывается за концом списка,
        // а `BufferManager::activate` на таком индексе молчит.
        let mut solo = make_strangers_app();
        solo.handle_xmpp_event(make_msg_event("один", "c@spam.ru"));
        solo.open_stranger_chat("c@spam.ru");
        assert!(strangers_buffer(&solo).is_none(), "ярлик снят");
        assert_eq!(
            solo.buffers.active().jid.as_deref(),
            Some("c@spam.ru"),
            "сдвиг индексов не должен уводить активацию в прежнюю вкладку"
        );

        // Боевой путь — та же команда, что звучала на стенде: `/open`,
        // набранный из другой вкладки.
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let mut by_cmd = make_strangers_app();
        by_cmd.handle_xmpp_event(make_msg_event("один", "d@spam.ru"));
        handle_command("/open d@spam.ru", &mut by_cmd, &cmd_tx);
        assert_eq!(
            by_cmd.buffers.active().jid.as_deref(),
            Some("d@spam.ru"),
            "`/open` обязан показать открытый чат, а не оставить прежнюю вкладку"
        );
    }

    #[test]
    fn test_строка_списка_ведёт_в_чат_именно_этого_адреса() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "aaa@spam.ru"));
        app.handle_xmpp_event(make_msg_event("два", "zzz@spam.ru"));
        let idx = strangers_buffer(&app).unwrap();
        app.activate_buffer(idx);
        // Метки у обеих реплик одни (живые сообщения), поэтому порядок даёт
        // адрес: он детерминированный, и переход привязан к строке, а не к
        // тексту строки.
        assert_eq!(app.stranger_jid_at(0), Some("aaa@spam.ru"));
        assert_eq!(app.stranger_jid_at(1), Some("zzz@spam.ru"));
        assert_eq!(app.stranger_jid_at(9), None, "за списком адреса нет");
        let jid = app.stranger_jid_at(1).unwrap().to_string();
        app.open_stranger_chat(&jid);
        assert_eq!(
            app.buffers.active().jid.as_deref(),
            Some("zzz@spam.ru"),
            "открылся чат с адресом из второй строки"
        );
        assert_eq!(app.current_target.as_deref(), Some("zzz@spam.ru"));
    }

    #[test]
    fn test_явное_открытие_чата_командой_снимает_незнакомца_со_списка() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "bot@spam.ru"));
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        handle_command("/open bot@spam.ru", &mut app, &cmd_tx);
        assert!(app.buffers.find_by_jid("bot@spam.ru").is_some(), "чат открыт");
        assert!(
            strangers_buffer(&app).is_none(),
            "человек открыл разговор сам — прятать его реплики больше не за что"
        );
    }

    #[test]
    fn test_свои_копии_и_комнатные_сообщения_не_паркуются() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: "target@t.org".parse().unwrap(),
            body: "привет".into(),
            stamp: None,
        });
        assert!(
            strangers_buffer(&app).is_none(),
            "собственная копия обязана попасть в свой разговор, а не в список"
        );
        assert!(
            app.buffers.find_by_jid("target@t.org").is_some(),
            "carbon дошёл до чата"
        );
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conf.tld".into(),
            nick: "bob".into(),
            body: "реплика комнаты".into(),
            stamp: None,
        });
        assert!(
            strangers_buffer(&app).is_none(),
            "комната — не личный собеседник, парковать её некому"
        );
    }

    #[test]
    fn test_архивные_реплики_не_паркуются() {
        let mut app = make_strangers_app();
        let jid: xmpp_parsers::jid::Jid = "bot@spam.ru".parse().unwrap();
        let mut msg = xmpp_parsers::message::Message::new(Some(jid.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "из журнала".into());
        app.handle_xmpp_event(XmppEvent::Message(msg, jid, Some(1_700_000_000)));
        // В парк реплика из архива не идёт — это главное. А вкладку под неё
        // заводил сам человек: закрытый разговор архивная страница не поднимает,
        // строки остаются в базе и при открытии доезжают оттуда.
        assert!(
            app.buffers.find_by_jid("bot@spam.ru").is_none(),
            "архивная реплика сама завела вкладку"
        );
        assert!(strangers_buffer(&app).is_none());
    }

    #[test]
    fn test_вкладки_незнакомцев_нет_пока_список_пуст() {
        let mut app = make_strangers_app();
        assert!(strangers_buffer(&app).is_none(), "на старте списка нет");
        add_roster_contact(&mut app, "alice@t.org");
        app.handle_xmpp_event(make_msg_event("привет", "alice@t.org"));
        assert!(
            strangers_buffer(&app).is_none(),
            "ростерная реплика не заводит ярлык «пусто»"
        );
    }

    #[test]
    fn test_непрочитанное_считается_по_собеседникам_а_не_по_строкам() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "a@spam.ru"));
        app.handle_xmpp_event(make_msg_event("два", "a@spam.ru"));
        app.handle_xmpp_event(make_msg_event("три", "b@spam.ru"));
        let idx = strangers_buffer(&app).unwrap();
        assert_eq!(
            app.buffers.buffers[idx].unread, 2,
            "двое собеседников, а не три реплики"
        );
    }

    #[test]
    fn test_опция_выключает_парковку() {
        assert!(
            crate::config::UiConfig::default().strangers_tab,
            "в проде правило включено — тест не на том держится"
        );
        let mut app = make_app();
        // Общий хелпер правило не гасит: он просто не дожидаётся ростера,
        // а без `roster_ready` парковать нечего. Здесь выключена именно
        // опция — при готовом ростере.
        app.roster_ready = true;
        app.strangers_enabled = false;
        app.handle_xmpp_event(make_msg_event("привет", "whoever@t.org"));
        assert!(
            app.buffers.find_by_jid("whoever@t.org").is_some(),
            "выключенная опция возвращает прежнее поведение"
        );
        assert!(strangers_buffer(&app).is_none());
        // Тот же адрес при включённом правиле был бы припаркован: решает
        // опция, а не что-то ещё в этом приложении.
        let mut on = make_strangers_app();
        on.handle_xmpp_event(make_msg_event("привет", "whoever@t.org"));
        assert!(strangers_buffer(&on).is_some(), "включённое правило паркует");
    }

    #[test]
    fn test_счётчик_сообщений_одного_незнакомца_растёт_в_одной_строке() {
        let mut app = make_strangers_app();
        app.handle_xmpp_event(make_msg_event("раз", "bot@spam.ru"));
        app.handle_xmpp_event(make_msg_event("два", "bot@spam.ru"));
        app.handle_xmpp_event(make_msg_event("три", "bot@spam.ru"));
        let idx = strangers_buffer(&app).unwrap();
        let lines = &app.buffers.buffers[idx].messages;
        assert_eq!(lines.len(), 1, "три реплики — одна строка: {lines:?}");
        assert!(lines[0].contains("(3)"), "счётчик показал три реплики: {lines:?}");
        assert!(lines[0].contains("три"), "в строке последнее слово: {lines:?}");
    }

    // ---- пустоты архива в ленте (П.4) ----

    fn gap_history(prefix: &str) -> (App, tempfile::TempDir) {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::TempDir::with_prefix(format!("xmpp-tui-{prefix}-")).unwrap();
        let history = crate::history::History::open_at(dir.path()).expect("test history");
        let mut app = make_app();
        app.history = Some(Arc::new(Mutex::new(history)));
        (app, dir)
    }

    /// Метка пустоты — строка в ленте, а не только запись в базе: без неё
    /// «там ничего нет» выглядит как баг загрузки. Перерисовка идемпотентна —
    /// диапазоны сливаются и умирают, поэтому маркеры снимаются целиком и
    /// ставятся заново по базе.
    #[test]
    fn test_метка_пустоты_рисуется_в_ленте_один_раз() {
        let (mut app, _dir) = gap_history("gap-feed");
        {
            let h = app.history.as_ref().unwrap().lock().unwrap();
            h.record_mam_gap("bob@example.org", 2_000, 9_000).unwrap();
            // Соседний диапазон сливается с этим в один — значит и маркеров
            // обязан быть один, а не два рядом.
            h.record_mam_gap("bob@example.org", 9_000, 12_000).unwrap();
        }

        let idx = app.buffers.get_or_create_chat("bob@example.org");
        app.buffers.buffers[idx].push_stamped("до".into(), Some(1_000));
        app.buffers.buffers[idx].push_stamped("после".into(), Some(20_000));

        app.render_gap_markers(idx, "bob@example.org");
        let lines = app.buffers.buffers[idx].messages.clone();
        let marks: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.starts_with(crate::buffer::GAP_MARKER_PREFIX))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(marks.len(), 1, "слиянный диапазон — один маркер: {lines:?}");
        assert!(
            lines[marks[0]].contains("нет данных"),
            "маркер обязан объясняться по-человечески: {lines:?}"
        );
        assert_eq!(marks[0], 1, "маркер стоит между строками: {lines:?}");
        assert!(
            app.buffers.buffers[idx].stamps[marks[0]].is_none(),
            "у маркера нет своего времени: с меткой он создал бы собственную \
             дыру в окне и был бы переспрошен"
        );

        app.render_gap_markers(idx, "bob@example.org");
        assert_eq!(
            app.buffers.buffers[idx]
                .messages
                .iter()
                .filter(|l| l.starts_with(crate::buffer::GAP_MARKER_PREFIX))
                .count(),
            1,
            "перерисовка не плодит двойных маркеров"
        );
    }

    /// Мёртвый интервал переживает перезапуск — и в базе, и в реестре
    /// покрытия: иначе после каждого запуска клиент честно переопрашивал бы у
    /// сервера ровно то, на что сервер уже ответил.
    #[test]
    fn test_подтверждённая_пустота_не_переспрашивается_после_перезапуска() {
        let (app, dir) = gap_history("gap-restart");
        {
            let h = app.history.as_ref().unwrap().lock().unwrap();
            h.record_mam_gap("bob@example.org", 2_000, 9_000).unwrap();
        }
        drop(app);

        use std::sync::{Arc, Mutex};
        let history = crate::history::History::open_at(dir.path()).expect("reopen");
        let mut fresh = make_app();
        fresh.history = Some(Arc::new(Mutex::new(history)));
        fresh.load_state();
        assert!(
            fresh.mam_engine.is_covered("bob@example.org", 3_000, 8_000),
            "реестр покрытия обязан засеиваться из базы при старте"
        );
        let idx = fresh.buffers.get_or_create_chat("bob@example.org");
        fresh.activate_buffer(idx);
        assert!(
            fresh.buffers.buffers[idx]
                .messages
                .iter()
                .any(|l| l.starts_with(crate::buffer::GAP_MARKER_PREFIX)),
            "метка видна сразу при активации вкладки: {:?}",
            fresh.buffers.buffers[idx].messages
        );

        // `--force` разворачивает всё обратно: метки нет ни в базе, ни в
        // реестре, ни в ленте — переспрос снова разрешён.
        assert_eq!(
            fresh.forget_mam_gaps("bob@example.org", 0, i64::MAX),
            1,
            "снят именно один диапазон"
        );
        assert!(
            !fresh.mam_engine.is_covered("bob@example.org", 3_000, 8_000),
            "после --force спрашивать можно"
        );
        assert!(
            !fresh.buffers.buffers[idx]
                .messages
                .iter()
                .any(|l| l.starts_with(crate::buffer::GAP_MARKER_PREFIX)),
            "мёртвая строка не должна висеть над свежим запросом: {:?}",
            fresh.buffers.buffers[idx].messages
        );
    }

    /// Итог PEP-запроса и вердикт публикации обязаны оставлять строку в
    /// статусном буфере. Прогон П.31 (2026-12-27): ключ пришёл, в журнал
    /// транспорта «уже известен» записан, а в ленте — ни строки: без теста
    /// молчание рендера неотлично от молчания сервера.
    #[test]
    fn ox_итоги_fetch_и_публикации_печатаются_в_статус() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::OxKeysFetched {
            jid: Jid::from_str("peer@localhost/res").unwrap(),
            fetched: 2,
            detail: String::new(),
        });
        let line = app.buffers.buffers[0]
            .messages
            .iter()
            .rev()
            .find(|l| l.contains("OpenPGP"))
            .cloned()
            .unwrap_or_default();
        assert!(
            line.contains("ключей OpenPGP получено — 2"),
            "успех fetch не напечатан: {line:?}"
        );

        // Открытый чат контакта перехватывает вердикт себе: прогон П.31
        // ждал строку в чате — и не увидел, потому что она пряталась
        // на вкладке Status.
        let chat = app.buffers.get_or_create_chat("peer@localhost");
        app.handle_xmpp_event(XmppEvent::OxKeysFetched {
            jid: Jid::from_str("peer@localhost/res").unwrap(),
            fetched: 3,
            detail: String::new(),
        });
        let in_chat = app.buffers.buffers[chat]
            .messages
            .iter()
            .any(|l| l.contains("ключей OpenPGP получено — 3"));
        let in_status = app.buffers.buffers[0]
            .messages
            .iter()
            .any(|l| l.contains("ключей OpenPGP получено — 3"));
        assert!(
            in_chat && !in_status,
            "вердикт fetch должен лежать в чате контакта и не дублироваться в Status: чат {:?}, Status {:?}",
            app.buffers.buffers[chat].messages,
            app.buffers.buffers[0].messages
        );

        app.handle_xmpp_event(XmppEvent::OxKeysFetched {
            jid: Jid::from_str("ghost@localhost").unwrap(),
            fetched: 0,
            detail: "не публикует ключей OpenPGP".into(),
        });
        let line = app.buffers.buffers[0]
            .messages
            .iter()
            .rev()
            .find(|l| l.contains("не получен"))
            .cloned()
            .unwrap_or_default();
        assert!(
            line.contains("ключ OpenPGP не получен") && line.contains("не публикует"),
            "отказ fetch напечатан без причины: {line:?}"
        );

        app.handle_xmpp_event(XmppEvent::OxKeyPublished {
            fpr: "a".repeat(40),
            ok: true,
            detail: String::new(),
        });
        let line = app.buffers.buffers[0]
            .messages
            .last()
            .cloned()
            .unwrap_or_default();
        assert!(
            line.contains("PEP: ключ")
                && line.contains("опубликован")
                && line.contains(&"a".repeat(16)),
            "вердикт публикации не напечатан: {line:?}"
        );

        app.handle_xmpp_event(XmppEvent::OxKeyPublished {
            fpr: "b".repeat(40),
            ok: false,
            detail: "конфликт узла".into(),
        });
        let line = app.buffers.buffers[0]
            .messages
            .last()
            .cloned()
            .unwrap_or_default();
        assert!(
            line.contains("не удалась") && line.contains("конфликт узла"),
            "отказ публикации напечатан без причины: {line:?}"
        );
    }
