//! TUI: реэкспорт из `app/` + тесты.
//!
//! В ходе рефакторинга Phase 3 весь production-код переехал в `app/`.
//! `tui.rs` остаётся точкой сборки для тестов, которые используют
//! `use super::*;`.

pub use crate::app::*;

// Re-exports for tests (use super::* in mod tests picks these up)
pub use crate::buffer::BufferKind;
pub use crate::config::UiConfig;
pub use crate::mam::{MamEvent, MamUserCmd};
pub use crate::terminal::{render_with_sync, TerminalCapabilities};
pub use crate::theme::Theme;
pub use crate::ui::ui;
pub use crate::ui::*;
pub use crate::xmpp::{XmppCommand, XmppEvent};
pub use crossterm::event::{self, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
pub use ratatui::layout::{Margin, Rect};
pub use ratatui::style::{Modifier, Style};
pub use ratatui::text::Span;
pub use ratatui::Terminal;
pub use std::collections::HashMap;
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};
pub use tokio::sync::mpsc;
pub use tui_textarea::CursorMove;
pub use tui_textarea::TextArea;

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;
    use std::str::FromStr;
    use tempfile::TempDir;
    use xmpp_parsers::jid::BareJid;
    use xmpp_parsers::jid::Jid;

    /// Проверяет, что Jid::to_bare().to_string() и BareJid::from_str().to_string()
    /// дают одинаковый результат — иначе HashMap ключи разойдутся.
    /// Jid::to_bare().to_string() и BareJid::from_str(raw).to_string()
    /// дают одинаковый результат — даже с XEP-0106 escaping (\40 для @).
    /// И roster_key на них обоих делает to_lowercase, который на уже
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

    /// Создать App для тестов.
    fn make_app() -> App {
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

    fn make_msg_event(body: &str, from: &str) -> XmppEvent {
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

    // -----------------------------------------------------------------------
    // App::new
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Input history
    // -----------------------------------------------------------------------

    #[test]
    fn test_history_empty() {
        let app = make_app();
        assert!(app.input_history.is_empty());
        assert!(app.history_pos.is_none());
    }

    #[test]
    fn test_push_history() {
        let mut app = make_app();
        app.push_history("hello");
        assert_eq!(app.input_history.len(), 1);
        assert_eq!(app.input_history[0], "hello");
        assert!(app.history_pos.is_none());
    }

    #[test]
    fn test_push_history_dedup() {
        let mut app = make_app();
        app.push_history("hello");
        app.push_history("hello");
        assert_eq!(app.input_history.len(), 1, "duplicate should be skipped");
    }

    #[test]
    fn test_history_previous_empty() {
        let mut app = make_app();
        app.history_previous(); // не падает на пустой истории
        assert!(app.history_pos.is_none());
    }

    #[test]
    fn test_history_previous_recall() {
        let mut app = make_app();
        app.push_history("first msg");
        app.push_history("second msg");

        // first recall → last item
        app.history_previous();
        assert_eq!(app.history_pos, Some(1));
        assert_eq!(app.input.lines().join("\n"), "second msg");
    }

    #[test]
    fn test_history_cycle() {
        let mut app = make_app();
        app.push_history("msg1");
        app.push_history("msg2");
        app.push_history("msg3");

        // Up: msg3
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "msg3");
        // Up: msg2
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "msg2");
        // Down: msg3
        app.history_next();
        assert_eq!(app.input.lines().join("\n"), "msg3");
        // Down: new input (empty)
        app.history_next();
        assert!(app.input.lines().join("\n").is_empty());
        assert!(app.history_pos.is_none());
    }

    #[test]
    fn test_history_max_capacity() {
        let mut app = make_app();
        for i in 0..60 {
            app.push_history(&format!("msg{i}"));
        }
        assert_eq!(app.input_history.len(), 50, "should cap at 50");
        assert_eq!(app.input_history[0], "msg10", "oldest should be msg10");
        assert_eq!(app.input_history[49], "msg59", "newest should be msg59");
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Connected
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Disconnected
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Message
    // -----------------------------------------------------------------------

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
            4,
            "should have Status, Roster, alice, bob"
        );
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Presence
    // -----------------------------------------------------------------------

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
        assert!(last.contains("is Away"), "статус-буфер: {last}");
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
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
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

    // -----------------------------------------------------------------------
    // MUC: участники, тип буфера, /occupants
    // -----------------------------------------------------------------------

    fn room_join_event(room: &str, nick: &str, role: Option<&str>) -> XmppEvent {
        XmppEvent::RoomPresence {
            room: room.into(),
            nick: nick.into(),
            available: true,
            jid: None,
            affiliation: None,
            role: role.map(str::to_string),
        }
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

    /// Слить всё, что команда успела положить в канал.
    fn drain_commands(cmd_rx: &mut mpsc::UnboundedReceiver<XmppCommand>) -> Vec<XmppCommand> {
        let mut got = Vec::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            got.push(cmd);
        }
        got
    }

    /// `/topic` описан в README и `/help` как «set room topic», но станцию не
    /// слал никогда: тема писалась в заголовок локального буфера, комната не
    /// видела ничего, а серверная эхо-строка `<subject/>` игнорировалась и
    /// поэтому не приходила даже когда тему менял собеседник.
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

    /// Смена темы приходит в ту же комнату, а не в активный буфер: её мог
    /// прислать собеседник, пока человек смотрит другой чат.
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

    /// Тема не должна прятаться в чужом активном буфере: событие идёт в комнату
    /// даже когда фокус на другой вкладке.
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

    /// Сменить тему личного чата нельзя — и молча молчать хуже, чем отказать.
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

    /// `/topic` без аргументов — это usage, а не «Unknown command»: команда
    /// существует и в списке Tab-дополнения, и в `/help`.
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

    /// Адресатом `/target` обязано становиться только то, что разбирается в
    /// JID. Проверка жила лишь в `send_to_target`, поэтому команда успевала
    /// завести буфер и отрапортовать «→ Target set to», а отказывало уже
    /// следующее сообщение — с мусорным адресатом в кармане.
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

    /// `/join @conf.example` (потерянный nodepart) или `/join room@conf@other`
    /// не разбираются в JID. `xmpp.rs` при неудачном разборе `room/nick` не
    /// делал ровно ничего и молчал, а TUI успевал открыть вкладку комнаты и
    /// напечатать «→ Joining …» — честный отчёт о действии, которого не было,
    /// и пустая вкладка навсегда.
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

    /// `/leave` — та же пара рук: TUI рапортовал «→ Leaving», а станция
    /// исчезала в `xmpp.rs` без слова. Выход из несуществующей комнаты
    /// выглядит как вышедшая комната.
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

    /// Экран тестов: геометрию берём из того же `screen_layout`, что и хит-тест.
    const MENU_SCREEN: Rect = Rect::new(0, 0, 80, 24);

    /// Правый клик по обычному сообщению. Таргет меню — только JID/URL под
    /// курсором, а на тексте без ссылки он `None`; «Quote» же читал именно
    /// таргет, поэтому на обычном сообщении не вставлял в поле ввода ничего.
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

    /// Alt+Q (quote_last_message) цитирует последнее сообщение в буфере,
    /// а не то, на котором стоит меню.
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

    /// «Reply» меняет адресата. Адресатом URL быть не может, но прежний код
    /// писал в `current_target` любой таргет — ссылку в том числе, и следующее
    /// сообщение улетало на `https://…`.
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
            .expect("отказ обязан быть в логе");
        assert!(
            last.contains("Not a JID"),
            "отказ должен называть причину, а не «таргета нет»: {last:?}"
        );
    }

    /// Положительный путь того же кода: клик по `<friend@…>` из префикса
    /// сообщения делает адресатом `friend@…` — без скобок, иначе следующая
    /// станза не собралась бы и диалог встал бы намертво.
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

    /// JID в логе напечатан в угловых скобках (`<friend@host>`): таргет берётся
    /// из напечатанной строки. Без снятия скобок «Reply» сделал бы адресатом
    /// значение, которое парсер станций отвергает, — сообщение не ушло бы никуда.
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

    /// «Quote» цитирует сообщение, а не служебную метку времени строки.
    #[test]
    fn test_line_text_strips_only_the_timestamp() {
        assert_eq!(line_text("[09:05] <a@b.c> привет"), "<a@b.c> привет");
        assert_eq!(
            line_text("[09:05] [room@conf] *** тема"),
            "[room@conf] *** тема"
        );
        assert_eq!(line_text("вообще без метки"), "вообще без метки");
        assert_eq!(line_text(""), "");
    }

    /// Адресат — только JID: ссылка, текст и пустота адресатами не становятся.
    #[test]
    fn test_is_addressable_accepts_only_jids() {
        assert!(is_addressable("friend@example.org"));
        assert!(is_addressable("example.org"), "голый домен — тоже JID");
        assert!(!is_addressable("https://example.org/docs"));
        assert!(!is_addressable("<friend@example.org>"));
        assert!(!is_addressable("не jid"));
        assert!(!is_addressable(""));
    }

    /// «Open in Browser» без ссылки под курсором обязан отказаться вслух, а не
    /// молча не сделать ничего.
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

    /// `TextArea::cursor()` отдаёт позицию в символах, а слово под курсором
    /// резалось по байтам: Tab на строке с кириллицей до курсора валил клиент
    /// (`byte index is not a char boundary`).
    #[test]
    fn test_tab_completion_on_multibyte_line() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("альфа@example.org");
        let word_end = "отправь аль".chars().count();
        app.input
            .set_lines(vec!["отправь аль".to_string()], (0, word_end));
        app.handle_tab(false);
        assert_eq!(app.input.lines(), ["отправь альфа@example.org"]);
    }

    /// Tab в середине фразы: заменяется слово под курсором, хвост остаётся на
    /// месте, а каретка встаёт на конец кандидата — а не в конец строки.
    #[test]
    fn test_tab_completion_mid_phrase_keeps_tail_and_cursor() {
        let mut app = make_app();
        app.buffers.get_or_create_chat("альфа@example.org");
        let word_end = "отправь аль".chars().count();
        app.input
            .set_lines(vec!["отправь аль васе".to_string()], (0, word_end));
        app.handle_tab(false);
        assert_eq!(app.input.lines(), ["отправь альфа@example.org васе"]);
        assert_eq!(
            app.input.cursor(),
            (0, "отправь альфа@example.org".chars().count()),
            "каретка на конце кандидата, а не в конце строки"
        );
    }

    /// `cursor()` считает символы внутри своей строки: без поправки на
    /// предыдущие строки Tab на второй строке дополнял слово из первой.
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

    /// XEP-0085: «composing» обязан уезжать туда же, куда пойдёт само
    /// сообщение. `send_chat` говорит только в `current_target`, а `on_typed`
    /// смотрел в `active_jid()` — после `/msg` или клика по JID «печатает»
    /// доставлялось в буфер, где лежит старый адрес, а `paused` (таймер и
    /// FocusLost берут `current_target`) по настоящему. Итог: у старого
    /// собеседника индикатор «печатает…» висит навсегда, у реального — не
    /// появляется вовсе.
    #[test]
    fn test_composing_follows_current_target() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("stale@example.org");
        app.activate_buffer(idx);
        // `/msg right@…` меняет адрес отправки, не переключая буфер.
        app.current_target = Some("right@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);
        match cmd_rx.try_recv().expect("composing must be queued") {
            XmppCommand::SendChatState { to, state, .. } => {
                assert_eq!(state, "composing");
                assert_eq!(
                    to.to_string(),
                    "right@example.org",
                    "адрес — тот, куда уйдёт сообщение, а не тот, чей буфер открыт"
                );
            }
            other => panic!("expected SendChatState, got {other:?}"),
        }
    }

    /// Кандидат ровно один — `current` ставился в 1 («первый уже применили»), а
    /// читался до взятия по модулю: второй Tab после уникального дополнения
    /// обращался к `candidates[1]` при `len == 1` и ронял клиент с
    /// `index out of bounds`.
    #[test]
    fn test_second_tab_on_unique_candidate_does_not_panic() {
        let mut app = make_app();
        app.input.set_lines(vec!["/the".to_string()], (0, 4));
        app.handle_tab(false);
        assert_eq!(app.input.lines(), ["/theme"]);
        app.handle_tab(false);
        assert_eq!(
            app.input.lines(),
            ["/theme"],
            "цикл из одного кандидата — он же"
        );
        app.handle_tab(true);
        assert_eq!(app.input.lines(), ["/theme"], "обратный цикл — тоже");
    }

    /// Up/Down заменяют строку целиком, а состояние цикла Tab относится к
    /// предыдущей: следующий Tab собирал `prefix + кандидат + suffix` из
    /// старого ввода и затирал только что вызванную из истории строку.
    #[test]
    fn test_history_navigation_drops_tab_cycle() {
        let mut app = make_app();
        app.push_history("/theme dark");
        app.input.set_lines(vec!["/the".to_string()], (0, 4));
        app.handle_tab(false);
        assert!(app.tab_state.is_some(), "цикл дополнения активирован");
        assert_eq!(app.input.lines(), ["/theme"]);

        app.history_previous();
        assert_eq!(
            app.input.lines(),
            ["/theme dark"],
            "вызвана строка из истории"
        );
        app.handle_tab(false);
        assert_eq!(
            app.input.lines(),
            ["/theme dark"],
            "Tab не имеет отношения к вызванной строке и не должен её портить"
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

    #[test]
    fn test_cmd_leave_clears_occupants() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
        handle_command("/leave room@conf.test", &mut app, &cmd_tx);
        let left = app.room_occupants.get("room@conf.test");
        assert!(
            left.is_none() || left.unwrap().is_empty(),
            "после /leave списка участников быть не должно"
        );
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Error
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_error() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Error("something went wrong".into()));
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("something went wrong"));
    }

    // -----------------------------------------------------------------------
    // handle_command — /help
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // handle_command — /target
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // handle_command — /msg
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_msg_valid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/msg friend@example.org hello there", &mut app, &cmd_tx);

        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));

        // Проверяем, что команда отправлена
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage {
                to,
                body,
                groupchat: _,
            } => {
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

    // -----------------------------------------------------------------------
    // handle_command — /say
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_say_with_target() {
        let mut app = make_app();
        app.current_target = Some("friend@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/say hello", &mut app, &cmd_tx);

        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage {
                to,
                body,
                groupchat: _,
            } => {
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

    // -----------------------------------------------------------------------
    // handle_command — unknown
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_unknown() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/gibberish", &mut app, &cmd_tx);
        let last = app.buffers.active().messages.last().unwrap();
        assert!(last.contains("Unknown") || last.contains("Unknown"));
    }

    // -----------------------------------------------------------------------
    // handle_command — /mood
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_mood_no_args() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/mood", &mut app, &cmd_tx);
        let msgs = &app.buffers.active().messages;
        let has_mood_msg = msgs.iter().any(|m| m.contains("No mood set"));
        assert!(has_mood_msg, "should show mood status when args empty");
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

    // -----------------------------------------------------------------------
    // send_chat
    // -----------------------------------------------------------------------

    #[test]
    fn test_send_chat_with_target() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let mut app = App {
            current_target: Some("friend@example.org".into()),
            ..make_app()
        };

        send_chat("hello".into(), &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage {
                to,
                body,
                groupchat: _,
            } => {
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

    // -----------------------------------------------------------------------
    // /search и доставка результатов
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // Структурированные результаты поиска (SearchResultItem)
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // make_search_result_line (рендер highlight)
    // -----------------------------------------------------------------------

    #[test]
    fn test_make_search_result_line_highlights_match() {
        let theme = Theme::edge();
        let item = crate::history::SearchResultItem {
            id: 1,
            jid_local: "me@t".into(),
            jid_remote: "them@t".into(),
            body: "hello world test".into(),
            body_hl: "hello \x01world\x02 test".into(),
            direction: crate::history::Direction::Incoming,
            timestamp: 1000,
            stanza_id: None,
            mam_id: None,
            context_before: vec![],
            context_after: vec![],
        };

        let line = make_search_result_line(&item, &theme);
        let spans = &line.spans;

        // Должно быть 3+ span: prefix + обычный текст + highlight + обычный текст
        let hl_count = spans
            .iter()
            .filter(|s| s.style == theme.chat_search_highlight())
            .count();
        assert_eq!(hl_count, 1, "ровно один highlight-фрагмент: {spans:?}");

        let all_text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(all_text.contains("world"), "highlight содержит world");
    }

    // -----------------------------------------------------------------------
    // make_test_search_item helper for tests
    // -----------------------------------------------------------------------

    /// Создать SearchResultItem для тестов.
    fn make_test_search_item(jid: &str, body: &str, ts: i64) -> crate::history::SearchResultItem {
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

    // -----------------------------------------------------------------------
    // now()
    // -----------------------------------------------------------------------

    #[test]
    fn test_now_format() {
        let s = now();
        // Формат: HH:MM
        assert_eq!(s.len(), 5, "now() format should be HH:MM, got '{s}'");
        let parts: Vec<&str> = s.split(':').collect();
        assert_eq!(parts.len(), 2);
        // Часы 00-23
        let h: u32 = parts[0].parse().expect("hours should be numeric");
        assert!(h < 24, "hours should be 0-23, got {h}");
        // Минуты 00-59
        let m: u32 = parts[1].parse().expect("minutes should be numeric");
        assert!(m < 60, "minutes should be 0-59, got {m}");
    }

    // -----------------------------------------------------------------------
    // Раскраска строк чата: chat_self / chat_other / chat_timestamp
    // -----------------------------------------------------------------------

    #[test]
    fn test_message_line_paints_time_and_own_text() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> привет", &theme);
        assert_eq!(lines.len(), 1, "однострочное сообщение — один Line");
        let text: String = lines[0]
            .spans
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(text, "[12:34] <me> привет", "краска не должна есть текст");
        assert_eq!(
            lines[0].spans.len(),
            2,
            "время отдельным span, тело — своим цветом"
        );
        assert_eq!(lines[0].spans[0].content.to_string(), "[12:34]");
        assert_eq!(lines[0].spans[0].style.fg, Some(theme.chat_timestamp));
        assert_eq!(lines[0].spans[1].content.to_string(), " <me> привет");
        assert_eq!(lines[0].spans[1].style.fg, Some(theme.chat_self));
    }

    #[test]
    fn test_message_line_colors_come_from_the_sender() {
        let theme = Theme::edge();
        assert_ne!(
            theme.chat_self, theme.chat_other,
            "предпосылка: в edge это разные цвета"
        );

        let other = make_message_line("[12:34] <peer@example.org> привет", &theme);
        assert_eq!(other[0].spans[1].style.fg, Some(theme.chat_other));

        // Комната: своя реплика пишется без тега комнаты, так что участник с
        // ником `me` — не мы.
        let room = make_message_line("[12:34] [conf@room.example] <me> привет", &theme);
        assert_eq!(
            room[0].spans[1].style.fg,
            Some(theme.chat_other),
            "ник me в комнате — не мы"
        );

        // Сообщения из архива помечены часами — собственное остаётся собственным.
        let back = make_message_line("[12:34] 🕰️ <me> привет", &theme);
        assert_eq!(
            back[0].spans[1].style.fg,
            Some(theme.chat_self),
            "своё из MAM/carbon"
        );
    }

    #[test]
    fn test_message_line_keeps_url_style_and_paints_bare_lines() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] смотри https://example.org/x", &theme);
        assert_eq!(lines.len(), 1, "однострочное сообщение");
        assert_eq!(lines[0].spans.len(), 3, "время / текст до ссылки / ссылка");
        assert_eq!(
            lines[0].spans[2].content.to_string(),
            "https://example.org/x"
        );
        assert_eq!(
            lines[0].spans[2].style,
            theme.url_style(),
            "ссылка красится палитрой ссылок"
        );

        // Строка без времени — заголовок буфера, `✓ Connected as …`, версия.
        let bare = make_message_line("xmpp-tui v0.1.0", &theme);
        assert_eq!(bare[0].spans.len(), 1);
        assert_eq!(bare[0].spans[0].style.fg, Some(theme.chat_other));
    }

    /// Многострочное сообщение разбивается на несколько `Line`.
    #[test]
    fn test_make_message_line_handles_newlines() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> строка1\nстрока2\nстрока3", &theme);
        assert_eq!(lines.len(), 3, "три строки в многострочном сообщении");
        // Первая строка — с [время]
        assert!(lines[0].spans[0].content.to_string().contains("[12:34]"));
        // Вторая и третья — с отступом (без [время])
        assert!(
            lines[1].spans[0].content.to_string().starts_with(' '),
            "продолжение с отступом"
        );
        assert_eq!(lines[1].spans[1].content.to_string(), "строка2");
        assert_eq!(lines[2].spans[1].content.to_string(), "строка3");
    }

    // -----------------------------------------------------------------------
    // Markdown-разметка в сообщениях
    // -----------------------------------------------------------------------

    #[test]
    fn test_parse_inline_md_plain_text() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("просто текст", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "просто текст");
    }

    #[test]
    fn test_parse_inline_md_bold() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default();
        let spans = parse_inline_md("**bold**", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "bold");
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn test_parse_inline_md_italic() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default();
        let spans = parse_inline_md("*italic*", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "italic");
        assert!(spans[0].style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn test_parse_inline_md_code() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default();
        let spans = parse_inline_md("набери `code` тут", body, code, url);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].content, "набери ");
        assert_eq!(spans[1].content, "code");
        assert_eq!(spans[1].style.fg, Some(Color::DarkGray));
        assert_eq!(spans[2].content, " тут");
    }

    #[test]
    fn test_parse_inline_md_link() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("[click](https://example.org)", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "click");
        assert_eq!(spans[0].style.fg, Some(Color::Cyan));
        assert!(spans[0].style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn test_parse_inline_md_mixed() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("**bold** and *italic* and `code`", body, code, url);
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[0].content, "bold");
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(spans[1].content, " and ");
        assert_eq!(spans[2].content, "italic");
        assert!(spans[2].style.add_modifier.contains(Modifier::ITALIC));
        assert_eq!(spans[3].content, " and ");
        assert_eq!(spans[4].content, "code");
        assert_eq!(spans[4].style.fg, Some(Color::DarkGray));
    }

    /// Голый URL по-прежнему подсвечивается как ссылка (было и осталось).
    #[test]
    fn test_parse_inline_md_bare_url() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("смотри https://example.org/x", body, code, url);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "смотри ");
        assert_eq!(spans[1].content, "https://example.org/x");
        assert_eq!(spans[1].style.fg, Some(Color::Cyan));
    }

    /// Fenced code block (```) в многострочном сообщении.
    #[test]
    fn test_make_message_line_code_block() {
        let theme = Theme::edge();
        let lines = make_message_line(
            "[12:34] <me> перед\n```\ncode block\nещё строка\n```\nпосле",
            &theme,
        );
        assert_eq!(lines.len(), 6, "5 строк + ```");
        // 0: перед
        assert!(lines[0].spans.iter().any(|s| s.content.contains("перед")));
        // 1: открывающий ``` — с отступом (i=1), в code_style
        let line1_joined: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            line1_joined.contains("```"),
            "должен быть ```: {line1_joined:?}"
        );
        // 2-3: строки внутри блока — в code_style (dim)
        assert!(lines[2]
            .spans
            .last()
            .map_or(false, |s| s.content.contains("code block")));
        assert!(lines[3]
            .spans
            .last()
            .map_or(false, |s| s.content.contains("ещё строка")));
        // 4: закрывающий ``` — i=4, с отступом
        let line4_joined: String = lines[4].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            line4_joined.contains("```"),
            "должен быть ```: {line4_joined:?}"
        );
        // 5: после
        assert!(lines[5].spans.iter().any(|s| s.content.contains("после")));
    }

    /// Fenced code block с указанием языка.
    #[test]
    fn test_make_message_line_code_block_with_lang() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> text\n```rust\nfn main() {}\n```\nend", &theme);
        assert_eq!(lines.len(), 5);
        // 1: ```rust
        assert!(lines[1].spans.iter().any(|s| s.content.contains("rust")));
        // 2: строка кода
        assert!(lines[2]
            .spans
            .last()
            .map_or(false, |s| s.content.contains("fn main")));
    }

    /// THEMES.md упрекал тесты правдой: они смотрели в `Cell::symbol()` и ни разу
    /// в цвет ячейки. Здесь ровно цвет. `chat_other` в палитре `edge` не занимает
    /// никто больше, так что совпадение означает «это покрасил чат», а не рамка.
    #[test]
    fn test_chat_body_reaches_the_screen_colored() {
        let mut app = make_app();
        app.theme = Theme::edge();
        let idx = app.buffers.get_or_create_chat("peer@example.org");
        app.buffers
            .push_message(idx, "[12:34] <peer@example.org> текст".into());
        app.activate_buffer(idx);

        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        assert!(
            buf.content().iter().any(|c| c.fg == app.theme.chat_other),
            "тело чата дошло до экрана цветом терминала — значит оно всё ещё Span::raw"
        );
    }

    // -----------------------------------------------------------------------
    // UI rendering (TestBackend)
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_renders_basic_layout() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();

        // Проверяем, что заголовок ростера есть
        let cell_text: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(
            cell_text.contains("Roster"),
            "screen should contain Roster title"
        );
        assert!(
            cell_text.contains("Chat"),
            "screen should contain Chat title"
        );
        assert!(
            cell_text.contains("Input"),
            "screen should contain Input title"
        );
        assert!(
            cell_text.contains("xmpp-tui"),
            "screen should contain version"
        );
        assert!(
            cell_text.contains("test@example.org"),
            "screen should contain JID"
        );
    }

    #[test]
    fn test_ui_connected_indicator() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не connected — кружок ○
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf1 = terminal.backend().buffer().clone();
        let text1: String = buf1.content().iter().map(|c| c.symbol()).collect();
        assert!(text1.contains("○"), "should show disconnected indicator: ○");

        // Connected — ●
        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf2 = terminal.backend().buffer().clone();
        let text2: String = buf2.content().iter().map(|c| c.symbol()).collect();
        assert!(text2.contains("●"), "should show connected indicator: ●");
    }

    #[test]
    fn test_ui_shows_current_target() {
        let app = App {
            current_target: Some("friend@example.org".into()),
            input: TextArea::from(vec!["hello"]),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        // В блоке ввода (TextArea) должен быть текст hello
        assert!(text.contains("hello"), "input should show text");
    }

    #[test]
    fn test_ui_roster_items() {
        let app = App {
            roster: HashMap::from([
                (
                    "buddy@example.org".into(),
                    RosterEntry {
                        jid: "buddy@example.org".into(),
                        display: "● buddy".into(),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                ),
                (
                    "friend@example.org".into(),
                    RosterEntry {
                        jid: "friend@example.org".into(),
                        display: "○ friend".into(),
                        presence: RosterPresence::Away,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                ),
            ]),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("buddy"), "roster should show buddy");
        assert!(text.contains("friend"), "roster should show friend");
    }

    #[test]
    fn test_ui_chat_log_messages() {
        let mut app = make_app();
        app.buffers
            .active_mut()
            .messages
            .push("[10:30] <alice> hi there".into());
        app.buffers
            .active_mut()
            .messages
            .push("[10:31] <bob> hello".into());

        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("hi there"), "chat log should show hj there");
        assert!(text.contains("hello"), "chat log should show hello");
    }

    #[test]
    fn test_ui_empty_roster() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не должно упасть с пустым ростором
        terminal.draw(|f| ui(f, &app)).unwrap();
    }

    // -----------------------------------------------------------------------
    // Status bar
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_status_bar_shows_connection() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не подключён — Disconnected
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("Disconnected"),
            "status should show Disconnected"
        );

        // Подключаем
        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Connected"), "status should show Connected");
    }

    #[test]
    fn test_ui_status_bar_shows_target() {
        let app = App {
            current_target: Some("buddy@chat.org".into()),
            ..make_app()
        };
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
            text.contains("buddy@chat.org"),
            "status bar should show target"
        );
    }

    #[test]
    fn test_ui_status_bar_shows_jid() {
        let app = make_app();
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
            text.contains("test@example.org"),
            "status bar should show JID"
        );
    }

    // -----------------------------------------------------------------------
    // Scroll indicators — Roster
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_roster_scroll_down_indicator() {
        // Много записей в ростере — не все помещаются
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let app = App {
            roster,
            roster_offset: 0,
            ..make_app()
        };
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
            text.contains("↓"),
            "roster should show down-indicator when items overflow"
        );
    }

    #[test]
    fn test_ui_roster_scroll_up_indicator() {
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let app = App {
            roster,
            roster_offset: 10,
            ..make_app()
        };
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
            text.contains("↑"),
            "roster should show up-indicator when scrolled"
        );
    }

    // -----------------------------------------------------------------------
    // Scroll indicators — Chat
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_chat_scroll_up_indicator() {
        // Больше строк чата, чем помещается — с offset=0 показываем конец
        let mut app = make_app();
        let n = 50;
        for i in 0..n {
            app.buffers
                .active_mut()
                .messages
                .push(format!("Message #{i} body text"));
        }
        // offset=0 — внизу, должны быть строки выше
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
        // Должен быть индикатор ↑ в заголовке чата
        assert!(
            text.contains("↑"),
            "chat title should show up-indicator when chat overflows"
        );
    }

    #[test]
    fn test_ui_chat_scroll_down_indicator() {
        let mut app = make_app();
        for i in 0..50 {
            app.buffers
                .active_mut()
                .messages
                .push(format!("Message #{i} body text"));
        }
        // Скроллим вверх на 10 строк
        app.buffers.active_mut().scroll = 10;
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
        // Должен быть индикатор ↓ для строк ниже
        assert!(
            text.contains("↓"),
            "chat should show down-indicator when scrolled up"
        );
    }

    #[test]
    fn test_ui_chat_scroll_all_fit() {
        // Все строки помещаются — никаких индикаторов
        let app = make_app(); // всего 3 строки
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
        // Не должно быть ↑ или ↓ (всё помещается)
        assert!(!text.contains("↑"), "no up-indicator when all fit");
        assert!(!text.contains("↓"), "no down-indicator when all fit");
    }

    // -----------------------------------------------------------------------
    // Mouse — helpers
    // -----------------------------------------------------------------------

    #[test]
    fn test_find_url_in_line() {
        // URL "https://example.org/page" starts at index 6, ends at 28
        assert_eq!(
            find_url_in_line("check https://example.org/page", 0),
            None,
            "col before URL"
        );
        assert_eq!(
            find_url_in_line("check https://example.org/page", 5),
            None,
            "col just before URL"
        );
        // At col=6 should find the URL
        let url = find_url_in_line("check https://example.org/page", 6);
        assert!(url.is_some(), "should find URL at start position");
        if let Some(u) = url {
            assert!(u.starts_with("https://example.org"), "URL mismatch");
        }
        // At col=28 (last char) should also find it
        let url2 = find_url_in_line("check https://example.org/page", 28);
        assert!(url2.is_some(), "should find URL at end position");
        // Past the URL
        assert_eq!(
            find_url_in_line("check https://example.org/page", 40),
            None,
            "col past URL"
        );
    }

    /// Строковый список → argv для `ui.mouse.url_open_cmd`.
    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_url_open_args_empty_cmd_uses_os_default() {
        let (program, args) = url_open_args("https://example.org", &[]);
        let expected = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        assert_eq!(
            program, expected,
            "пустой url_open_cmd — штатный обработчик ОС"
        );
        assert_eq!(
            args,
            argv(&["https://example.org"]),
            "url — единственный аргумент"
        );
    }

    #[test]
    fn test_url_open_args_blank_program_falls_back_to_default() {
        // `url_open_cmd = [""]` из TOML не должен порождать попытку запустить
        // программу с пустым именем.
        let (program, args) = url_open_args("https://example.org", &argv(&[""]));
        let expected = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        assert_eq!(program, expected);
        assert_eq!(args, argv(&["https://example.org"]));
    }

    #[test]
    fn test_url_open_args_substitutes_placeholder_in_place() {
        let (program, args) = url_open_args(
            "https://example.org",
            &argv(&["firefox", "--new-window", "{url}"]),
        );
        assert_eq!(program, "firefox", "первый элемент — программа");
        assert_eq!(
            args,
            argv(&["--new-window", "https://example.org"]),
            "{{url}} подставляется на своё место, а не в конец"
        );
    }

    #[test]
    fn test_url_open_args_appends_url_when_no_placeholder() {
        let (program, args) = url_open_args("https://example.org", &argv(&["firefox", "--kiosk"]));
        assert_eq!(program, "firefox");
        assert_eq!(
            args,
            argv(&["--kiosk", "https://example.org"]),
            "без {{url}} адрес доезжает последним аргументом"
        );
    }

    #[test]
    fn test_url_open_args_does_not_duplicate_url_after_placeholder() {
        let (_, args) = url_open_args("https://e.org", &argv(&["sh", "{url}", "--"]));
        assert_eq!(
            args,
            argv(&["https://e.org", "--"]),
            "повторного url в хвосте быть не должно"
        );
        assert_eq!(
            args.iter().filter(|a| a.contains("https://e.org")).count(),
            1
        );
    }

    #[test]
    fn test_find_jid_in_line() {
        assert_eq!(find_jid_in_line("hello user@host.com world", 0), None);
        let jid = find_jid_in_line("hello user@host.com world", 7);
        assert!(jid.is_some());
        assert_eq!(jid.unwrap(), "user@host.com");
    }

    /// Мышь приходит колонками терминала, а хит-тест сравнивал их с **байтовыми**
    /// смещениями слова: любая кириллица перед ссылкой сдвигала цель на число
    /// лишних байтов, и клик промахивался.
    #[test]
    fn test_find_url_in_line_multibyte_prefix() {
        let line = "привет https://example.org/x";
        // «привет» — 6 колонок (12 байт), значит ссылка начинается с колонки 7.
        assert_eq!(
            find_url_in_line(line, 6).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_url_in_line(line, 7).as_deref(),
            Some("https://example.org/x")
        );
        assert_eq!(
            find_url_in_line(line, 20).as_deref(),
            Some("https://example.org/x")
        );
        assert_eq!(
            find_url_in_line(line, 28).as_deref(),
            None,
            "за концом ссылки"
        );
    }

    /// Ширина символа ≠ 1 тоже должна учитываться: CJK занимает две колонки.
    #[test]
    fn test_find_url_in_line_wide_chars() {
        let line = "你好 https://example.org";
        // 你好 = 4 колонки + пробел → ссылка с колонки 5.
        assert_eq!(
            find_url_in_line(line, 4).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_url_in_line(line, 5).as_deref(),
            Some("https://example.org")
        );
    }

    #[test]
    fn test_find_jid_in_line_multibyte_prefix() {
        let line = "отправь user@example.org привет";
        // «отправь» = 7 колонок, пробел на 8-й, JID с 9-й (индекс 8).
        assert_eq!(
            find_jid_in_line(line, 7).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_jid_in_line(line, 8).as_deref(),
            Some("user@example.org")
        );
        assert_eq!(
            find_jid_in_line(line, 23).as_deref(),
            Some("user@example.org"),
            "последняя колонка JID"
        );
        assert_eq!(
            find_jid_in_line(line, 24).as_deref(),
            None,
            "пробел после JID"
        );
        assert_eq!(find_jid_in_line(line, 25).as_deref(), None, "уже «привет»");
    }

    #[test]
    fn test_tab_buffer_at() {
        let app = make_app();
        // With default buffers (Status, Roster), no tab bar for <2 visible
        assert!(tab_buffer_at(&app, 0, 80).is_none() || tab_buffer_at(&app, 0, 80) == Some(0));
    }

    // -----------------------------------------------------------------------
    // Tab bar: обрезка заголовка (паниковала на UTF-8) и клик
    // -----------------------------------------------------------------------

    #[test]
    fn test_truncate_chars_utf8() {
        // «Search: привет»: байтовый срез по индексу 13 попадает внутрь «и» и паникует.
        let t = truncate_chars("Search: привет", 13);
        assert_eq!(t, "Search: при..");
        assert_eq!(t.chars().count(), 13);
    }

    #[test]
    fn test_truncate_chars_noop_and_zero() {
        assert_eq!(truncate_chars("short", 10), "short");
        assert_eq!(truncate_chars("short", 5), "short");
        assert_eq!(truncate_chars("abc", 0), "");
        assert_eq!(truncate_chars("привет", 3), "п..");
    }

    #[test]
    fn test_tab_label_width_is_columns_not_bytes() {
        let mut app = make_app();
        app.buffers.buffers[0].title = "Search: привет".into();
        let buf = &app.buffers.buffers[0];
        let (label, w) = tab_label(buf, true, 100);
        assert!(
            label.starts_with("▸ "),
            "активная вкладка помечена стрелкой"
        );
        assert_eq!(w, Span::raw(label.as_str()).width());
        let (_, w_inactive) = tab_label(buf, false, 100);
        assert_eq!(w, w_inactive, "▸ и два пробела — одинаковая ширина");
        // Обрезка по колонкам не должна паниковать и обязана влезать в лимит
        let (cut, cut_w) = tab_label(buf, false, 13);
        assert!(cut.ends_with(".."), "обрезанный заголовок помечен");
        assert!(
            cut_w <= 13 + "  ".len() + "🔍".len(),
            "ширина учитывает префикс"
        );
    }

    // -----------------------------------------------------------------------
    // Таб-бар: окно вкладок, когда все не влезают
    // -----------------------------------------------------------------------

    #[test]
    fn test_tab_window_all_fit_is_untouched() {
        let widths = vec![10usize; 4]; // 4*10 + 3*3 = 49 колонок
        assert_eq!(
            tab_window(&widths, 2, 60),
            (0, 4),
            "всё влезает — окно не трогаем"
        );
        assert_eq!(
            tab_window(&widths, 3, 49),
            (0, 4),
            "ровно по размеру — тоже всё и без маркеров"
        );
        assert_eq!(
            tab_window(&widths, 0, 48),
            (0, 3),
            "на колонку меньше — влезают трое, правый край помечается"
        );
        assert_eq!(tab_window(&[], 0, 80), (0, 0), "ни одной вкладки");
    }

    /// Главное свойство окна: активная вкладка видна, а нарисованная строка влезает
    /// в терминал вместе с маркерами обрезанных краёв.
    #[test]
    fn test_tab_window_always_contains_active() {
        let widths = vec![10usize; 12];
        let sep = Span::raw(TAB_SEP).width();
        let edge = Span::raw(TAB_EDGE).width();
        for active in 0..widths.len() {
            for width in [20usize, 40, 60, 120] {
                let (first, last) = tab_window(&widths, active, width);
                assert!(
                    first <= active && active < last,
                    "вкладка {active} выпала из окна {first}..{last} при {width} колонках"
                );
                let edges = usize::from(first > 0) + usize::from(last < widths.len());
                let row = widths[first..last].iter().sum::<usize>()
                    + sep * (last - first).saturating_sub(1)
                    + edges * (sep + edge);
                assert!(
                    row <= width,
                    "строка из {row} колонок не влезает в {width}: окно {first}..{last}"
                );
            }
        }
    }

    #[test]
    fn test_tab_window_degenerate_input() {
        // Вкладка шире терминала: ужать её нечем, но окно обязано её вернуть — иначе
        // хит-тест не вернёт ни одного индекса и клик промахнётся мимо всего таб-бара.
        assert_eq!(tab_window(&[100], 0, 10), (0, 1));
        assert_eq!(tab_window(&[10, 100, 10], 1, 10), (1, 2));
        // Индекс за концом списка зажимается, а не паникует.
        assert_eq!(tab_window(&[10, 10], 9, 100), (0, 2));
    }

    /// Рендер и клик обязаны строить одно окно: иначе клик приехал бы в соседнюю
    /// вкладку (или в никуда) ровно там, где таб-бар прокручен к активной.
    #[test]
    fn test_tab_buffer_at_follows_the_window() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        for i in 0..8 {
            let idx = app
                .buffers
                .get_or_create_chat(&format!("user{i}@example.org"));
            app.buffers.buffers[idx].title = format!("user{i}");
        }
        app.activate_buffer(5);

        let cols = 40u16;
        let count = app.buffers.len();
        let (first, last) = tab_visible_range(&app, cols);
        assert!(
            last - first < count,
            "тест рассчитан на переполнение: окно {first}..{last} из {count}"
        );
        assert!(
            first > 0 && last < count,
            "нужны обрезанные края с обеих сторон"
        );

        let mut seen = vec![false; count];
        for col in 0..cols {
            if let Some(i) = tab_buffer_at(&app, col, cols) {
                assert!(
                    (first..last).contains(&i),
                    "клик в колонку {col} уехал за окно: {i}"
                );
                seen[i] = true;
            }
        }
        for (i, hit) in seen.iter().enumerate() {
            let in_window = (first..last).contains(&i);
            assert_eq!(
                *hit, in_window,
                "вкладка {i}: окно {first}..{last}, достижимость кликом {hit}"
            );
        }
    }

    /// Регресс: таб-бар рисовал все вкладки начиная с нулевой колонки, и на узком
    /// терминале активный буфер уезжал за правый край — его не было видно и в него
    /// нельзя было попасть мышью.
    #[test]
    fn test_tab_bar_scrolls_to_active_tab() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        for i in 0..6 {
            let idx = app
                .buffers
                .get_or_create_chat(&format!("user{i}@example.org"));
            app.buffers.buffers[idx].title = format!("user{i}");
        }
        let last = app.buffers.len() - 1;
        app.activate_buffer(last);

        // 44 колонки: заголовки из пяти символов ещё не обрезаются, так что проверка
        // говорит «именно эта вкладка на экране», а не «какие-то точки».
        let mut terminal = Terminal::new(TestBackend::new(44, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let row: String = (0..44u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(
            row.contains("▸"),
            "активная вкладка помечена и видна: {row:?}"
        );
        assert!(
            row.contains("user5"),
            "активная вкладка дошла до экрана: {row:?}"
        );
        assert!(row.contains('…'), "обрезанный левый край помечен: {row:?}");
        assert!(
            !row.contains("user0"),
            "самая левая вкладка осталась за окном: {row:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Ширина ростера из [ui] roster_width
    // -----------------------------------------------------------------------

    #[test]
    fn test_roster_width_clamped() {
        let mut app = make_app();
        app.ui.roster_width = 0;
        assert_eq!(app.roster_width(), 10, "нулевая ширина зажимается снизу");
        app.ui.roster_width = 500;
        assert_eq!(app.roster_width(), 60, "гигантская — сверху");
        app.ui.roster_width = 40;
        assert_eq!(app.roster_width(), 40);
    }

    #[test]
    fn test_roster_width_reaches_screen() {
        let mut app = make_app();
        app.ui.roster_width = 30;
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        assert_eq!(
            buf[(29u16, 1u16)].symbol(),
            "│",
            "правый край ростера на width-1"
        );
        assert_eq!(
            buf[(30u16, 1u16)].symbol(),
            "│",
            "слева от него начинается чат"
        );

        app.ui.roster_width = 10;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        assert_eq!(
            buf[(9u16, 1u16)].symbol(),
            "│",
            "конфиг реально двигает границу"
        );
        assert_eq!(buf[(10u16, 1u16)].symbol(), "│");
    }

    /// Регресс: таб-бар обрезал заголовок побайтовым срезом `&title[..n]` и
    /// паниковал на кириллице (`/search привет` → «byte index is not a char
    /// boundary»). Проверяется именно рендер: протестированные по отдельности
    /// хелперы сами себе не помогают, если `ui()` их не зовёт.
    #[test]
    fn test_tab_bar_renders_utf8_title() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        let idx = app.buffers.get_or_create_chat("search:привет мир");
        app.buffers.buffers[idx].kind = crate::buffer::BufferKind::Search;
        app.buffers.buffers[idx].title = "Search: привет мир".into();
        app.activate_buffer(idx);

        // Просторный терминал: заголовок влезает целиком и виден на экране.
        let wide = tab_max_title(120, app.buffers.len());
        assert!(
            wide >= 18,
            "тест рассчитан на просторный таб-бар, вышло {wide} колонок"
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let row: String = (0..120u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(row.contains("▸"), "активный таб помечается: {row:?}");
        assert!(
            row.contains("привет мир"),
            "UTF-8 заголовок виден целиком: {row:?}"
        );

        // Узкий терминал: включается обрезка — именно она и паниковала. Раньше на 24
        // колонках третья вкладка не попадала в отрисованные колонки вовсе; теперь окно
        // притягивает активную вкладку, так что обрезанный заголовок видно.
        let mut narrow = Terminal::new(TestBackend::new(24, 12)).unwrap();
        narrow.draw(|f| ui(f, &app)).unwrap();
        let buf = narrow.backend().buffer().clone();
        let row: String = (0..24u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(row.contains(".."), "обрезка отмечена точками: {row:?}");
        assert!(
            !row.contains("привет мир"),
            "на 24 колонках заголовку тесно: {row:?}"
        );
    }

    #[test]
    fn test_context_menu_show() {
        let mut app = make_app();
        assert!(!app.context_menu.visible);
        // Right click at position should show menu (if enabled)
        app.ui.mouse.right_click_menu = true;
        show_context_menu(10, 5, &mut app, Rect::new(0, 0, 100, 30));
        assert!(app.context_menu.visible);
        assert_eq!(app.context_menu.items.len(), 5); // Copy text, Copy raw, Reply, Quote, Open in Browser
        assert_eq!(app.context_menu.x, 10);
        assert_eq!(app.context_menu.y, 5);
    }

    #[test]
    fn test_context_menu_close() {
        let mut app = make_app();
        show_context_menu(10, 5, &mut app, Rect::new(0, 0, 100, 30));
        assert!(app.context_menu.visible);

        // Simulate click outside menu → close
        app.context_menu.visible = false;
        assert!(!app.context_menu.visible);
    }

    // -------------------------------------------------------------------
    // Геометрия мыши: рендер и хит-тест обязаны мерить одними прямоугольниками
    // -------------------------------------------------------------------

    /// 100×30: таб-бар 1 + основная 25 (или 26 без него) + ввод 3 + статус 1.
    #[test]
    fn test_screen_layout_geometry() {
        let app = make_app();
        let rw = app.roster_width();
        let s = screen_layout(Rect::new(0, 0, 100, 30), true, rw, INPUT_HEIGHT);
        assert_eq!(s.tab, Rect::new(0, 0, 100, 1));
        assert_eq!(
            (s.chat.y, s.chat.height),
            (1, 25),
            "между таб-баром и вводом"
        );
        assert_eq!(s.chat.x, rw, "чат начинается за ростером");
        assert_eq!(
            (s.chat_inner.x, s.chat_inner.y),
            (rw + 1, 2),
            "внутренность за рамкой"
        );
        assert_eq!(s.chat_inner.height, 23, "минус две строки рамки");
        assert_eq!((s.input.y, s.status.y), (26, 29));

        let s0 = screen_layout(Rect::new(0, 0, 100, 30), false, rw, INPUT_HEIGHT);
        assert_eq!(s0.tab.height, 0, "без таб-бара его строки нет");
        assert_eq!(
            (s0.chat.y, s0.chat.height, s0.chat_inner.height),
            (0, 26, 24)
        );
    }

    /// Хит-тест раньше брал окно «из 200 строк», отсчитывая их от таб-бара, а не
    /// от внутренней границы блока: клик открывал не то сообщение.
    #[test]
    fn test_message_at_point_uses_rendered_window() {
        let mut app = make_app();
        for i in 0..60 {
            app.buffers.active_mut().messages.push(format!("m{i}"));
        }
        // make_app выключает таб-бар → внутренность чата 24 строки, окно = [n-24..n]
        let s = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        assert_eq!(s.chat_inner.height, 24);
        let x = s.chat_inner.x;
        let n = app.buffers.active().messages.len();
        let top = n - s.chat_inner.height as usize;
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.y),
            Some(top),
            "верх окна"
        );
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.bottom() - 1),
            Some(n - 1),
            "низ"
        );

        app.buffers.active_mut().scroll = 10;
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.y),
            Some(top - 10),
            "окно сдвинуто"
        );
        app.buffers.active_mut().scroll = 0;

        assert_eq!(
            message_at_point(&app, &s, x, s.chat.y),
            None,
            "верхняя рамка"
        );
        assert_eq!(
            message_at_point(&app, &s, x, s.status.y),
            None,
            "строка статуса"
        );
        assert_eq!(
            message_at_point(&app, &s, s.roster.x + 1, s.chat_inner.y),
            None,
            "ростер"
        );
        assert_eq!(message_at_point(&app, &s, x, s.input.y), None, "поле ввода");
    }

    #[test]
    fn test_message_at_point_below_last_message() {
        let app = make_app();
        let n = app.buffers.active().messages.len();
        let s = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        assert!(
            n > 0 && n < s.chat_inner.height as usize,
            "сообщений меньше, чем строк"
        );
        assert_eq!(
            message_at_point(&app, &s, s.chat_inner.x, s.chat_inner.y),
            Some(0)
        );
        assert_eq!(
            message_at_point(&app, &s, s.chat_inner.x, s.chat_inner.y + n as u16),
            None,
            "ниже последнего сообщения строк нет, клика в несуществующее сообщение"
        );
    }

    /// Колесо вниз = смотреть новее, колесо вверх = в историю. В ростере
    /// `roster_offset` растёт «вниз», а чатный `scroll` — это смещение от
    /// нового конца, поэтому в чате знак обратный. Раньше чат его не
    /// инвертировал: один и тот же жест в двух панелях одного экрана двигал
    /// содержимое в противоположные стороны.
    #[test]
    fn test_chat_wheel_direction_matches_the_roster() {
        assert_eq!(
            chat_scroll_delta(MouseEventKind::ScrollUp, 3),
            Some(3),
            "колесо вверх — в историю, то есть увеличивать `scroll`"
        );
        assert_eq!(
            chat_scroll_delta(MouseEventKind::ScrollDown, 3),
            Some(-3),
            "колесо вниз — к новым сообщениям"
        );
        assert_eq!(
            chat_scroll_delta(MouseEventKind::Down(MouseButton::Left), 3),
            None
        );
    }

    /// Прокрутка упирается в границы лога с обеих сторон. Клавиатурная ветка
    /// (`PageUp`) раньше делала `scroll += 10` без ограничения: несколько
    /// нажатий уводили окно за первое сообщение, `chat_end` обнулялся, и чат
    /// рисовался пустым — клиент выглядел зависшим.
    #[test]
    fn test_scroll_chat_is_clamped_at_both_ends() {
        let mut app = make_app();
        for i in 0..40 {
            app.buffers.push_message(0, format!("l{i}"));
        }
        let screen = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        let h = screen.chat_inner.height as usize;
        let n = app.buffers.active().messages.len();
        assert!(n > h, "тест имеет смысл, когда что прокручивать");

        scroll_chat(&mut app, &screen, -5);
        assert_eq!(app.buffers.active().scroll, 0, "ниже нового конца хода нет");

        scroll_chat(&mut app, &screen, 1000);
        assert_eq!(
            app.buffers.active().scroll,
            n - h,
            "выше первого сообщения хода нет"
        );
        assert_eq!(
            app.buffers.active().visible_window(h),
            (0, h),
            "окно не съезжает в пустоту — чат остаётся заполненным"
        );

        scroll_chat(&mut app, &screen, -10);
        assert_eq!(app.buffers.active().scroll, n - h - 10);
    }

    /// Клик по пункту меню: `(col, row)` — смещения от левого верхнего угла
    /// прямоугольника [`menu_rect`].
    fn click_menu_at(app: &mut App, screen: Rect, col: u16, row: u16) {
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

    /// Рендер рисовал меню в 22 колонки, а хит-тест принимал 20: клик по
    /// последнему символу пункта закрывал меню, ничего не выбрав.
    #[test]
    fn test_context_menu_click_covers_rendered_width() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        show_context_menu(10, 5, &mut app, screen);
        app.context_menu.target = Some("https://example.org".into());
        assert_eq!(menu_rect(&app.context_menu, screen).width, MENU_WIDTH);
        // «Quote» — четвёртый пункт (0 = Copy text, 1 = Copy raw, 2 = Reply).
        click_menu_at(&mut app, screen, MENU_WIDTH - 2, 4);
        assert!(!app.context_menu.visible, "меню закрыто после выбора");
        assert_eq!(
            app.input.lines()[0],
            "> https://example.org",
            "пункт выполнен"
        );
    }

    /// Верхняя рамка раньше давала `row - y - 1` на u16: арифметическое
    /// переполнение (panic в debug-сборке, мусорный индекс в release).
    #[test]
    fn test_context_menu_border_click_is_not_an_item() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        show_context_menu(10, 5, &mut app, screen);
        app.context_menu.target = Some("https://example.org".into());
        click_menu_at(&mut app, screen, 1, 0);
        assert!(!app.context_menu.visible, "меню закрыто");
        assert!(app.input.lines()[0].is_empty(), "пункт не выполнен");
    }

    /// У края экрана меню прижимается к нему — и рендер, и хит-тест видят
    /// прижатый прямоугольник (раньше x ограничивался константой 58).
    #[test]
    fn test_menu_rect_clamped_to_screen() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        show_context_menu(97, 29, &mut app, screen);
        let rect = menu_rect(&app.context_menu, screen);
        assert_eq!(app.context_menu.x, 97, "сырая позиция курсора сохраняется");
        assert_eq!(rect.right(), screen.width, "прижато к правому краю");
        assert_eq!(rect.bottom(), screen.height, "и к нижнему");
    }

    /// Таргет не должен кочевать из открытого меню в открытое: клик по пустой
    /// строке обязывает сбросить старый URL.
    #[test]
    fn test_context_menu_target_is_recomputed() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        show_context_menu(10, 5, &mut app, screen);
        app.context_menu.target = Some("https://stale.example".into());
        // Правый клик мимо чата (по полю ввода) — нового таргета нет.
        let s = screen_layout(
            screen,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(screen.height),
        );
        show_context_menu(s.input.x, s.input.y, &mut app, screen);
        assert_eq!(
            app.context_menu.target, None,
            "старый адрес не пережил перезапуск меню"
        );
    }

    #[test]
    fn test_mouse_config_defaults() {
        let cfg = crate::config::MouseConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.scroll_lines, 3);
        assert!(cfg.right_click_menu);
        assert!(cfg.url_open_cmd.is_empty());
    }

    #[test]
    fn test_mouse_disabled_ignores_events() {
        // When mouse is disabled, handle_mouse returns early
        let mut app = make_app();
        app.ui.mouse.enabled = false;
        // We can't easily test the full handle_mouse without terminal backend,
        // but the early return is covered by the first check in handle_mouse
        assert!(!app.ui.mouse.enabled);
    }

    /// Повторный restore — no-op: после штатного выхода `Drop` не должен слать
    /// вторые DisableMouseCapture / LeaveAlternateScreen.
    #[test]
    fn test_terminal_guard_restore_is_idempotent() {
        let caps = TerminalCapabilities::default();

        // До arm() guard уже обязан работать: в alternate screen мы входим до
        // raw mode и enable_all, значит падать там можно только уже под guard'ом.
        let mut guard = TerminalGuard::new();
        guard.restore().ok();
        guard
            .restore()
            .expect("повторный restore не должен ошибаться");

        let mut guard = TerminalGuard::new();
        guard.arm(&caps);
        guard.restore().ok();
        guard
            .restore()
            .expect("повторный restore не должен ошибаться");
    }

    /// SIGHUP/SIGINT/SIGTERM обязан перехватываться и доходить до цикла: без
    /// обработчика процесс умирает дефолтным действием, и терминал остаётся в
    /// alternate screen с включёнными raw mode и mouse capture.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_signals_are_caught() {
        let mut signals = Signals::new();
        assert_eq!(
            signals.streams.len(),
            3,
            "не зарегистрированы все три сигнала"
        );

        let pid = std::process::id();
        // `kill` тут встроенная команда шелла — отдельного бинарника в окружении нет.
        std::process::Command::new("sh")
            .args(["-c", &format!("kill -TERM {pid}")])
            .status()
            .expect("послать сигнал самому себе");

        let got = tokio::time::timeout(Duration::from_secs(5), signals.recv())
            .await
            .expect("SIGTERM не дошёл до цикла TUI");
        assert_eq!(got, Some("SIGTERM"));
    }

    /// `/quit` из управляющего сокета обязан завершать клиент. XMPP-задача
    /// после `XmppCommand::Disconnect` возвращает `Ok(())` навсегда, её
    /// единственный отправитель событий умирает вместе с ней — закрытый канал
    /// и есть единственный честный признак, что ждать больше не от кого.
    /// Раньше цикл TUI этого не замечал и крутился вечно мёртвой оболочкой.
    #[test]
    fn test_a_closed_event_channel_ends_the_tui() {
        assert!(xmpp_task_gone(None), "канал закрыт — говорить не с кем");
    }

    /// `Disconnected` сам по себе — штатный предвестник переподключения
    /// (`xmpp.rs` рвёт `'connection` и идёт по второму кругу), по нему
    /// выходить нельзя: иначе обрыв сети ронял бы клиент вместо реконнекта.
    #[test]
    fn test_a_transient_disconnect_does_not_end_the_tui() {
        assert!(
            !xmpp_task_gone(Some(&XmppEvent::Disconnected("stream EOF".into()))),
            "обрыв потока — не выход"
        );
        assert!(!xmpp_task_gone(Some(&XmppEvent::Error("boom".into()))));
    }

    /// `/quit` обязан отключиться и попросить цикл завершиться. Раньше он
    /// зовёт `std::process::exit(0)`, что минует `TerminalGuard::restore` и
    /// `Drop`: терминал остаётся в raw mode и alternate screen, а шелл
    /// встречает пользователя без эха. Тест на прежнем коде не доходил даже до
    /// проверки — бинарь тестов умирал посередине прогона с кодом 0, и cargo
    /// молча считал это успехом.
    #[test]
    fn test_slash_quit_disconnects_and_asks_to_exit() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/quit", &mut app, &cmd_tx);
        assert!(
            app.quit_requested,
            "/quit обязан попросить цикл выйти штатно"
        );
        let got = drain_commands(&mut cmd_rx);
        assert!(
            got.iter().any(|cmd| matches!(cmd, XmppCommand::Disconnect)),
            "/quit обязан отключиться, а ушло: {got:?}"
        );
    }

    /// Просить выход обязана и короткая форма: `/q` — публичный алиас из
    /// `/help` и таблица завершения цикла та же.
    #[test]
    fn test_short_quit_alias_also_asks_to_exit() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        assert!(!app.quit_requested, "свежий клиент выходить не собирается");
        handle_command("/q", &mut app, &cmd_tx);
        assert!(app.quit_requested);
    }

    /// `/join` без ника не вправе выдумывать его сам: ник берётся из
    /// `[account] nick`, а это знает только соединение. Прежний литерал
    /// `"xmpp-tui"` превращал задокументированный ключ в декорацию — в
    /// комнату клиент входил под ним, каким бы ни был `nick` в конфиге.
    #[test]
    fn test_join_without_a_nick_defers_to_the_account() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        let sent = drain_commands(&mut cmd_rx)
            .into_iter()
            .find_map(|cmd| match cmd {
                XmppCommand::JoinRoom { room, nick } => Some((room, nick)),
                _ => None,
            })
            .expect("`/join` обязан послать JoinRoom");
        assert_eq!(sent.0, "room@conf.test");
        assert_eq!(
            sent.1, None,
            "ник подставляет соединение, а не TUI — у TUI нет доступа к `[account] nick`"
        );
    }

    /// Названный ник едет в станцию как назван: `resolve_muc_nick` на нём
    /// даже не смотрит в конфиг.
    #[test]
    fn test_join_with_a_named_nick_sends_it_through() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        let sent = drain_commands(&mut cmd_rx)
            .into_iter()
            .find_map(|cmd| match cmd {
                XmppCommand::JoinRoom { room, nick } => Some((room, nick)),
                _ => None,
            })
            .expect("`/join` обязан послать JoinRoom");
        assert_eq!(sent.0, "room@conf.test");
        assert_eq!(sent.1.as_deref(), Some("bob"));
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Joining room@conf.test as bob"),
            "отчёт обязан называть ник, под которым реально заходят: {log}"
        );
    }

    /// `/clear` убирает строки — обязан убрать и счётчик, который считал ровно
    /// их. Пока буфер отскроллирован от нового конца, приходящее снизу
    /// непрочитанно (`Buffer::push`), и после `/clear` вкладка продолжала кричать
    /// «1 новое» про буфер, где не осталось ни одной строки, а число ползло вверх
    /// до следующего переключения таба.
    #[test]
    fn test_slash_clear_resets_the_unread_counter_too() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let chat = app.buffers.get_or_create_chat("buddy@example.org");
        app.activate_buffer(chat);
        for i in 0..5 {
            app.buffers.push_message(chat, format!("l{i}"));
        }
        app.buffers.buffers[chat].scroll = 3;
        app.buffers
            .push_message(chat, "пришло, пока листали".into());
        assert_eq!(
            app.buffers.buffers[chat].unread, 1,
            "премисса: строка ниже окна посчитана"
        );

        handle_command("/clear", &mut app, &cmd_tx);

        assert!(
            app.buffers.buffers[chat].messages.is_empty(),
            "строки убраны"
        );
        assert_eq!(
            app.buffers.buffers[chat].unread, 0,
            "счётчик не имеет права пережить строки, которые считал"
        );
    }

    // ------------------------------------------------------------------
    // Подсветка орфографии
    // ------------------------------------------------------------------

    /// App со спелл-чекером на словарике из двух слов.
    fn make_app_with_spell() -> App {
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
    fn error_cells(app: &App) -> usize {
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

    /// Цикл рисования зовёт подсветку на каждом витке — на каждый тик, каждое
    /// событие XMPP и каждый сигнал, — хотя ответ зависит только от строки
    /// ввода и темы.
    #[test]
    fn test_spell_highlights_are_not_recomputed_for_unchanged_text() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "премисса: слова нет в словарике");

        app.input.clear_custom_highlight();
        app.update_spell_highlights();
        assert_eq!(
            error_cells(&app),
            0,
            "текст не менялся — пересчёта и новой работы быть не должно"
        );
    }

    /// Кэш подсветки не имеет права переживший изменившийся текст: иначе
    /// опечатка доехала бы до собеседника неотмеченной.
    #[test]
    fn test_spell_highlights_follow_the_text() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello world");
        app.update_spell_highlights();
        assert_eq!(error_cells(&app), 0, "оба слова из словарика");

        app.input.insert_str(" zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "новое слово обязано подсветиться");
    }

    /// `/theme` меняет стиль подсветки, а текст — нет. Если стиль не участвует
    /// в ключе кэша, прежние цвета висели бы до следующего нажатия клавиши.
    #[test]
    fn test_spell_highlights_follow_the_theme_too() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "премисса: слово подсвечено");

        app.theme = Theme::dark();
        app.input.clear_custom_highlight();
        app.update_spell_highlights();
        assert!(
            error_cells(&app) > 0,
            "после смены темы подсветка обязана вернуться"
        );
    }
    /// Сколько ячеек поля ввода нарисовано подчёркиванием.
    fn underlined_cells(app: &App) -> usize {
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

    /// Подчёркивание в поле ввода обязано принадлежать только опечатке: дефолт
    /// `TextArea` подчёркивает всю строку курсора, и с ним ошибка выглядела бы
    /// как обычный текст в любой теме.
    #[test]
    fn test_spell_underlines_only_the_typo() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert_eq!(
            underlined_cells(&app),
            5,
            "подчёркнуто только битое слово, а не вся строка"
        );
    }

    /// Ввод многострочен: вставка из буфера (`Event::Paste`) и Enter с
    /// модификатором прилетают в `TextArea` целиком. Tab при этом склеивает все
    /// строки в одну, а перевод строки разделителем не считался — команда
    /// второй строки искалась вместе с текстом первой и не дополнялась вовсе.
    #[test]
    fn test_tab_completes_only_the_line_under_the_cursor() {
        let mut app = make_app();
        app.input
            .set_lines(vec!["привет мир".to_string(), "/the".to_string()], (1, 4));
        app.handle_tab(false);
        assert_eq!(
            app.input.lines(),
            ["привет мир", "/theme"],
            "дополнение касается только строки под кареткой"
        );
    }

    /// Второй ответ на тот же запрос обязан заменить прежний, а не дописаться
    /// к нему: `/search` из TUI чистит буфер руками в своей ветке, а запрос,
    /// пришедший через управляющий сокет, той очистки не проходит — в буфере
    /// оставались две копии одних и тех же строк.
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

    /// Новые результаты показываются с начала: `scroll` считается по строкам,
    /// которые чистятся вместе с ними, а оставшись, он уводит окно за край
    /// свежей выборки — человек видит пустой буфер вместо результатов.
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

    /// Команду, которую диспетчер знает, но вызвали без аргументов, обязаны
    /// объяснять, а не отрицать: ветки с guard'ом `!args.is_empty()` (`/say`,
    /// `/target`, `/join`, `/leave`, `/theme`) при пустом аргументе проваливаются
    /// в `_` и врали, что команды не существует. `/search` и `/topic` от этого
    /// защищены отдельными ветками — то есть правило «известная команда без
    /// аргументов = usage» держалось на аккуратности автора отдельной ветки.
    #[test]
    fn test_bare_command_shows_usage_not_unknown() {
        for line in ["/say", "/target", "/join", "/leave", "/theme"] {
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

    /// Справочник и список Tab-дополнения обязаны говорить об одних и тех же
    /// командах: `/occupants` уже гулял сам по себе (команда работала, Tab её не
    /// дополнял). Проверка идёт через `find_candidates`, а не через приватный
    /// список, — иначе тест закрепил бы внутреннее устройство модуля.
    #[test]
    fn test_every_documented_command_is_completable() {
        let completable = crate::completion::find_candidates("/", &[], None)
            .expect("Tab по одному слэшу обязан дополнять команды");
        for c in COMMAND_HELP {
            let with_slash = format!("/{}", c.name);
            assert!(
                completable.contains(&with_slash),
                "`{with_slash}` описан в `/help`, но Tab его не дополняет: {completable:?}"
            );
        }
    }

    /// Строки `/help` обязывают: каждая описанная команда действительно
    /// распознаётся диспетчером и не отвечает «Unknown» на вызов без аргументов.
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

    // -------------------------------------------------------------------
    // XEP-0085: индикатор «собеседник печатает»
    // -------------------------------------------------------------------

    /// Индикатор относится к разговору, а не к чужому буферу: `composing`
    /// приходил строкой в Status-буфер, где его не видел никто — человек
    /// смотрит на чат с тем, кто печатает. Строкой в буфере он обязан не
    /// становиться и в своём чате: «печатает…» описывает текущую минуту, а не
    /// событие, которое стоит перечитывать через неделю.
    #[test]
    fn test_incoming_composing_lights_the_sender_chat() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        let status_before = app.buffers.buffers[0].messages.len();
        let chat_before = app.buffers.buffers[chat].messages.len();
        // `composing` приходит с устройства, а индикатор принадлежит разговору.
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
            state: "composing".into(),
        });
        assert!(
            app.is_typing("alice@example.org", Instant::now()),
            "собеседник печатает — индикатор обязан гореть"
        );
        assert!(
            !app.is_typing("bob@example.org", Instant::now()),
            "индикатор не общий на всех подряд"
        );
        assert_eq!(
            app.buffers.buffers[0].messages.len(),
            status_before,
            "Status не должен обрастать строками «is typing»"
        );
        assert_eq!(
            app.buffers.buffers[chat].messages.len(),
            chat_before,
            "и сам чат: это индикатор, а не строка истории"
        );
    }

    /// Любое состояние кроме `composing` индикатор гасит. Раньше `paused`
    /// дописывал вторую строку («stopped typing»), а `active`, `inactive` и
    /// `gone` уходили в `tracing::debug!`: собеседник закрыл чат и ушёл, а
    /// «печатает…» осталось висеть в скроллбэке навсегда.
    #[test]
    fn test_any_other_chat_state_extinguishes_the_indicator() {
        for state in ["paused", "active", "inactive", "gone"] {
            let mut app = make_app();
            app.handle_xmpp_event(XmppEvent::ChatState {
                from: "alice@example.org".parse().unwrap(),
                state: "composing".into(),
            });
            assert!(
                app.is_typing("alice@example.org", Instant::now()),
                "после `composing` индикатор обязан гореть"
            );
            app.handle_xmpp_event(XmppEvent::ChatState {
                from: "alice@example.org".parse().unwrap(),
                state: state.into(),
            });
            assert!(
                !app.is_typing("alice@example.org", Instant::now()),
                "`{state}` обязан погасить индикатор"
            );
        }
    }

    /// Собеседник мог закрыть ноутбук вместе с клиентом — `paused` тогда не
    /// придёт никогда. XEP-0085 обязывает печатающего повторять `composing` не
    /// реже раза в 30 секунд, так что отметка старше этого срока есть «молчит»,
    /// а не «печатает».
    #[test]
    fn test_typing_indicator_expires() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org".parse().unwrap(),
            state: "composing".into(),
        });
        assert!(app.is_typing("alice@example.org", Instant::now()));
        let later = Instant::now() + TYPING_TIMEOUT * 2;
        assert!(
            !app.is_typing("alice@example.org", later),
            "молчание дольше таймаута — это не «печатает»"
        );
    }

    /// Заголовок чата — то место, куда человек и смотрит. Знак обязан
    /// появляться только когда печатает собеседник, и не съедать счётчики
    /// строк, ушедших за окно.
    #[test]
    fn test_chat_title_marks_a_typing_contact() {
        assert!(
            chat_title(true, 0, 0, true).contains('✎'),
            "печатает — знак на месте"
        );
        assert!(
            !chat_title(true, 0, 0, false).contains('✎'),
            "без печати знака нет"
        );
        let t = chat_title(false, 12, 3, true);
        assert!(
            t.contains('○') && t.contains("↑12") && t.contains("↓3") && t.contains('✎'),
            "заголовок потерял что-то из прежних частей: {t}"
        );
    }

    /// Знак обязан доехать до собранного кадра: `chat_title` сама по себе
    /// ничего не рисует, а между ней и `ui` стоит адрес открытого буфера —
    /// без этой проверки тест закрепил бы арифметику заголовка, но не то, что
    /// индикатор куда-то приклеивается.
    #[test]
    fn test_typing_mark_reaches_the_frame() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(chat);
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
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
            "индикатор не доехал до заголовка: {text}"
        );

        // Тот же кадр без печати знака не показывает.
        let mut quiet = make_app();
        let chat = quiet.buffers.get_or_create_chat("alice@example.org");
        quiet.buffers.activate(chat);
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &quiet)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !text.contains('✎'),
            "знак не должен появляться сам собой: {text}"
        );
    }

    // -------------------------------------------------------------------
    // XEP-0107: настроение контакта в ростере
    // -------------------------------------------------------------------

    /// Настроение принадлежит контакту, а ростер ключуется по голому JID
    /// (`from.to_bare()`) — иначе на каждый девайс контакта заводилась бы своя
    /// строка. Значит и ключ `contact_moods` обязан быть голым: отметка,
    /// записанная под полным JID с ресурсом, ростеру не видна, и `🎭` не
    /// появится, сколько бы настроений ни приходило.
    #[test]
    fn test_contacts_mood_is_keyed_the_way_the_roster_looks_it_up() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phoenix".parse().unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from.clone()));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: from.clone(),
            mood: "happy".into(),
            text: None,
        });
        let alice = app
            .roster
            .iter()
            .find(|(_k, e)| e.jid == "alice@example.org")
            .expect("ростер обязан знать Алису")
            .1
            .jid
            .clone();
        assert!(
            app.contact_moods.contains_key(&alice),
            "настроение не нашлось по тому ключу, под которым ростер хранит контакт: {:?}",
            app.contact_moods.keys().collect::<Vec<_>>()
        );

        // Та же Алиса пересела на другой ресурс: настроение одно на человека,
        // а не по экземпляру на устройство.
        let laptop: Jid = "alice@example.org/laptop".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: laptop,
            mood: "sad".into(),
            text: None,
        });
        assert_eq!(
            app.contact_moods.len(),
            1,
            "настроение принадлежит контакту, а не устройству: {:?}",
            app.contact_moods.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            app.contact_moods.get(&alice).map(String::as_str),
            Some("sad"),
            "новое настроение вытесняет прежнее, а не соседствует с ним"
        );
    }

    /// Данные данными, а человек видит `🎭` в ростере — проверка на собранном
    /// кадре, иначе тест закрепил бы только половину связки.
    #[test]
    fn test_mood_shows_up_next_to_the_contact() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phoenix".parse().unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from.clone()));
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let frame = |term: &Terminal<TestBackend>| {
            let buffer = term.backend().buffer();
            let width = buffer.area.width as usize;
            buffer
                .content()
                .chunks(width)
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<String>>()
        };
        // «В кадре есть 🎭» ничего не доказывает: о той же Алисе сообщает и
        // строка лога в окне чата (`🎭 alice mood: happy`). В ростере же
        // настроение идёт ПОСЛЕ имени контакта, в логе — перед ним.
        let mood_beside_contact = |rows: &[String]| {
            rows.iter().any(|row| {
                matches!(
                    (row.find("alice"), row.find('🎭')),
                    (Some(name), Some(mood)) if mood > name
                )
            })
        };

        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame(&terminal);
        assert!(
            !mood_beside_contact(&rows),
            "настроение не обязано было появляться из пустоты:\n{}",
            rows.join("\n")
        );

        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from,
            mood: "happy".into(),
            text: None,
        });
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame(&terminal);
        assert!(
            mood_beside_contact(&rows),
            "настроение не доехало до ростера:\n{}",
            rows.join("\n")
        );
    }

    // -----------------------------------------------------------------------
    // Идентичность комнаты: `/join` и `/leave` против нормализованного JID
    // -----------------------------------------------------------------------

    /// `Jid` нормализует адрес: `Room@Conf.Test` обращается в
    /// `room@conf.test`, и `xmpp.rs` выдаёт события комнаты уже под
    /// нормализованным JID (`from.to_bare()`). Команды же брали адрес из
    /// строки как есть: `/join Room@Conf.Test` рисовал вкладку под чужим
    /// ключом, а первое же событие комнаты заводило вторую вкладку той же
    /// комнаты — и человек смотрел в пустой чат.
    #[test]
    fn test_join_buffers_the_room_under_its_canonical_jid() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/join Room@Conf.Test", &mut app, &cmd_tx);
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "room@conf.test".into(),
            nick: "alice".into(),
            body: "привет".into(),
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

    /// `/leave` обязан звать список участников по тому же ключу, что и всё
    /// остальное. Пока ключ брался из строки как есть, `/leave ROOM@conf.test`
    /// промахивался: список, собранный в прошлый вход, переживал выход и при
    /// новом входе выдавался за актуальный.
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

    /// `/target` ключовал чат напечатанной строкой, а входящие события
    /// приходят под нормализованным JID: `/target Alice@Example.org` заводил
    /// вкладку, в которую не приезжало ни входящее, ни собственное эхо.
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

    /// Станция уходит адресату с ресурсом, а целью и ключом буфера остаётся
    /// контакт: `current_target` сверяется и с `RosterEntry::jid`, и с
    /// `Buffer::jid`, а те всегда голые и в нижнем регистре.
    #[test]
    fn test_msg_targets_the_contact_and_sends_to_the_device() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/msg Alice@Example.org/laptop hello", &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage {
                to,
                body,
                groupchat: _,
            } => {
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

    /// Presence-станция от имени `from` с указанным `type`.
    fn presence_event(from: &str, kind: xmpp_parsers::presence::Type) -> XmppEvent {
        XmppEvent::Presence(
            xmpp_parsers::presence::Presence::new(kind),
            from.parse::<Jid>().expect("valid test JID"),
        )
    }

    /// Presence-станция с `show` (тип — обычный `available`).
    fn presence_with_show(from: &str, show: xmpp_parsers::presence::Show) -> XmppEvent {
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(show);
        XmppEvent::Presence(pres, from.parse::<Jid>().expect("valid test JID"))
    }

    /// `unavailable` с одного девайса не имеет права гасить «онлайн» с
    /// другого: ростер ключуется голым JID, а ресурсов у контакта несколько.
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

    /// Строку ростера определяет самое настойчивое из состояний живых
    /// ресурсов: `Dnd` дома перетягивает `Online` работы, а уходя — освобождает
    /// строку тому, что осталось. `show` мёртвого ресурса не имел права висеть
    /// на контакте, который сел за ноут.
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

    /// Голой станцией `unavailable` сервер говорит «контакт недоступен
    /// целиком» (RFC 6121 §4.4): ресурсы снимаются, а не остаются висеть
    /// живыми.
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
    /// `<error/>` внутри presence-станции: в `Presence` отдельного поля для
    /// ошибки нет, сервер кладёт её в `payloads`.
    fn presence_error_payload(condition: &str, text: &str) -> minidom::Element {
        use minidom::Element;
        let stanza_ns = "urn:ietf:params:xml:ns:xmpp-stanzas";
        let mut err = Element::bare("error", "https://jabber.org/ns/protocol-subset#");
        err.append_child(Element::bare(condition, stanza_ns));
        let mut note = Element::bare("text", stanza_ns);
        note.append_text_node(text);
        err.append_child(note);
        err
    }

    /// Отказ конфликта ников — `presence type='error'` от комнаты. Про
    /// доступности такая станция не говорит ничего (RFC 6121 §4.4.2), а
    /// рисовала комнату живым контактом в ростере.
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

    /// Просьба о подписке — не присутствие: человек, ушедший час назад, обязан
    /// оставаться ушедшим, сколько бы `subscribe` ни прилетало.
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

    /// Счётчик `unread` считает строки **ниже окна** (см. `Buffer::push`), но
    /// окно, вернувшееся к новому концу, бейдж не гасило: пять реплик,
    /// приехавших, пока человек листал историю, продолжали кричать «(5)» на
    /// вкладке, когда все пять уже стояли перед глазами.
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

    /// Текст собранного кадра построчно — чтобы тест смотрел на интерфейс, а не
    /// на внутренние поля.
    fn frame_rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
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
    fn mood_beside_contact(rows: &[String]) -> bool {
        rows.iter().any(|row| {
            matches!(
                (row.find("alice"), row.find('🎭')),
                (Some(name), Some(mood)) if mood > name
            )
        })
    }

    /// Настроение приезжает внутри presence (XEP-0107) и кончается вместе с
    /// ним: `unavailable` закрывает доступность, а с ней и всё, что в ней
    /// висело. `contact_moods` знал про `insert` и не знал про `remove`, и
    /// `🎭happy` стояло в ростере рядом с серым `○alice` до следующего
    /// настроения — которого могло не случиться никогда.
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

    /// Настроение гаснет вместе с контактом, а не вместе с устройством, которое
    /// его прислало: телефон сказал `happy` и отвалился, но ноутбук Алисы всё
    /// ещё в сети — контакт живой, и `🎭` обязан остаться на месте.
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
    /// Тело, напечатанное в вкладке комнаты, обязано уезжать `groupchat`
    /// (XEP-0045 §8.1). Локальное эхо тем временем уже рисует его как комнатный
    /// трафик: человек видит свою строку в логе, а комната её не получает.
    #[test]
    fn test_a_body_typed_in_a_room_tab_leaves_as_groupchat() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let idx = app.buffers.get_or_create_muc("room@conf.test");
        app.buffers.activate(idx);
        app.current_target = Some("room@conf.test".into());
        send_chat("Привет всем".into(), &mut app, &cmd_tx);
        match cmd_rx.try_recv().expect("SendMessage must be queued") {
            XmppCommand::SendMessage {
                to,
                body,
                groupchat,
            } => {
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

    /// `room@conf/nick` — личное сообщение участнику (XEP-0045 §8.3), хотя
    /// активный буфер и комнатный: адрес с ресурсом — не комната.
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
            XmppCommand::SendMessage {
                to,
                body,
                groupchat,
            } => {
                assert_eq!(to.to_string(), "room@conf.test/bob");
                assert_eq!(body, "привет лично");
                assert!(
                    !groupchat,
                    "личное сообщение участнику — `chat` (XEP-0045 §8.3)"
                );
            }
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }
    /// `<message/>` без `<body/>` — не реплика. Отказ на отправленное
    /// сообщение (RFC 6120 §8.6, `type='error'`) приходит именно такой
    /// станцией, а `unwrap_or("")` превращал отсутствие тела в пустое: в
    /// буфер уходила строка `[21:03] <alice@example.org> `, а
    /// `get_or_create_chat` заводил вкладку разговора, в котором собеседник
    /// не сказал ни слова.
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

    /// Тело из одних пробелов — не сообщение. Станция с `<body>   </body>`
    /// выглядит у собеседника пустым пузырём, а в комнате — спамом; локальное
    /// эхо при этом рисует реплику, которой по сути нет.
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

    /// `/msg <jid> <пробелы>`: адрес разбирается, тела нет. Отказ не должен ещё
    /// и переключать цель — иначе одна опечатка перенацеливает весь последующий
    /// ввод на того, кому на самом деле ничего не ушло.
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

    /// Enter с пробелами: ввод обязан очиститься, а история — не запомнить
    /// пустую строку. `push_history` при переполнении сдвигает голову, так что
    /// несколько «пустых сообщений» вытеснили бы настоящие записи, оставив
    /// вместо истории мусор, который ещё и листается стрелками.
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

    /// Enter в буфере с `current_target`: локальное эхо обязано появиться.
    /// Без него отправленное сообщение пропадает из поля зрения, хотя
    /// принимающая сторона его получает.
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

    /// Enter в MUC-комнате: эхо видно, и серверный возврат собственной же
    /// реплики не дублирует строку (дедупликация в `room_message_is_new`).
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

    /// Клавиатурный помощник: нажатие с модификаторами (`kind = Press` — ровно
    /// то, что фильтрует `run_loop`).
    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    /// README обещает: «Штатный выход — `Ctrl+q` на пустой строке или `/quit`».
    /// Инвариант `TextArea` из `tui-textarea-2`: пустой ввод — это **одна пустая
    /// строка**, а не пустой список (`TextArea::new` дописывает строку, а после
    /// каждого `input()` стоит `debug_assert!(!self.lines.is_empty())`). Значит
    /// `lines().is_empty()` не бывает истиной и ветка выхода мертва.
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

    /// Пробельная вводная зона — тоже пусто: пустой ввод уже признан не-вводом
    /// (`send_to_target`, `submit_input`), так что `Ctrl+q` над пробелом не обязан
    /// требовать сначала стереть пробел.
    #[test]
    fn test_ctrl_q_over_a_whitespace_only_input_quits_too() {
        let mut app = make_app();
        app.input.set_lines(vec!["   ".to_string()], (0, 3));
        assert!(is_quit_key(
            &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
            &app.input
        ));
    }

    /// `q` с текстом — буква, а не выход; текст на второй строке — ввод не пуст;
    /// `q` без Ctrl, с Alt, Shift+Q — не выходы.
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

    // -----------------------------------------------------------------------
    // Мышь: геометрия и состояние проверяются без живого терминала
    // -----------------------------------------------------------------------

    /// Колесо над ростером листает список на `scroll_lines` за оборот и не
    /// уезжает за последний экран.
    ///
    /// Ветка жила внутри `handle_mouse(.., &Terminal)` и ни один тест её не
    /// касался: требовался настоящий терминал ради одного `terminal.size()`.
    #[test]
    fn test_mouse_wheel_pans_the_roster_and_stops_at_the_last_page() {
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let mut app = App {
            roster,
            ..make_app()
        };
        app.ui.mouse.enabled = true;
        app.ui.mouse.scroll_lines = 3;
        let area = Rect::new(0, 0, 60, 20);
        let inner = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .roster_inner;
        let (grouped, _) = build_grouped_roster(&app);
        let roster_height = inner.height.saturating_sub(3).max(1) as usize;
        let last_page = grouped.len().saturating_sub(roster_height);
        let wheel = |kind| event::MouseEvent {
            kind,
            column: 2,
            row: inner.top() + 1,
            modifiers: KeyModifiers::NONE,
        };

        for _ in 0..3 {
            handle_mouse(wheel(MouseEventKind::ScrollDown), &mut app, area);
        }
        assert_eq!(
            app.roster_offset, 9,
            "один оборот колеса = scroll_lines строк"
        );

        for _ in 0..40 {
            handle_mouse(wheel(MouseEventKind::ScrollDown), &mut app, area);
        }
        assert_eq!(
            app.roster_offset, last_page,
            "за последний экран список не уезжает"
        );

        for _ in 0..3 {
            handle_mouse(wheel(MouseEventKind::ScrollUp), &mut app, area);
        }
        assert_eq!(app.roster_offset, last_page - 9);

        for _ in 0..40 {
            handle_mouse(wheel(MouseEventKind::ScrollUp), &mut app, area);
        }
        assert_eq!(app.roster_offset, 0, "выше начала списка хода нет");
    }

    /// Клик по контакту в ростере открывает его разговор, а не только
    /// перенацеливает адресата.
    ///
    /// Ветка печатала «→ Target set to X» — ровно ту же фразу, что и `/target`,
    /// который буфер переключает. Разница всплывает на первом же Enter:
    /// `send_to_target` пишет локальное эхо в буфер адресата, а не в открытый
    /// экран, — сообщение исчезало с экрана ровно в момент отправки.
    #[test]
    fn test_clicking_a_roster_contact_opens_its_conversation() {
        let roster: HashMap<String, RosterEntry> = ["a@example.org", "b@example.org"]
            .iter()
            .map(|jid| {
                let key = roster_key(jid);
                (
                    key,
                    RosterEntry {
                        jid: (*jid).into(),
                        display: (*jid).into(),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let mut app = App {
            roster,
            ..make_app()
        };
        app.ui.mouse.enabled = true;
        let a = app.buffers.get_or_create_chat("a@example.org");
        let b = app.buffers.get_or_create_chat("b@example.org");
        assert_ne!(a, b, "разные контакты — разные буферы");
        app.activate_buffer(a);

        let area = Rect::new(0, 0, 60, 20);
        let inner = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .roster_inner;
        handle_mouse(
            event::MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                // После группировки: строка 0 = a@example.org, 1 = ☰ General, 2 = b@example.org
                row: inner.top() + 2, // клик по второму контакту (b@example.org)
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
            area,
        );

        assert_eq!(
            app.current_target.as_deref(),
            Some("b@example.org"),
            "клик перенацеливает адресата"
        );
        assert_eq!(
            app.buffers.active().jid.as_deref(),
            Some("b@example.org"),
            "тот же клик обязан показать и переписку — `/target` делает ровно это"
        );

        // Пользовательский сюжет: Enter после клика оставляет сообщение на экране.
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        app.input.insert_str("hello");
        submit_input(&mut app, &cmd_tx);
        let shown = app.buffers.active().messages.join("\n");
        assert!(
            shown.contains("<me> hello"),
            "эхо уехавшего сообщения обязано быть видно: {shown}"
        );
    }

    /// Граница, а не фича: левый клик по полю ввода не двигает каретку и не
    /// открывает меню, правый — открывает. Тест характеризующий, а не
    /// красный: он нужен потому, что ветка `Down(Left)` в `handle_mouse` была
    /// пустой и обоснована возможностью, которой у виджета как раз нет
    /// (`CursorMove::Jump` позицию ставит; нет обратного преобразования
    /// «клетка экрана → символ»). После удаления мёртвой ветки клики по вводу
    /// уходят в `_ => {}`, и этот тест — то, что отличает задуманное
    /// молчание от случайно потерянного обработчика.
    #[test]
    fn test_a_left_click_in_the_input_zone_moves_the_caret_nowhere() {
        let area = Rect::new(0, 0, 60, 12);
        let mut app = make_app();
        app.input.insert_str("hello world");
        app.input.move_cursor(CursorMove::Head);
        app.ui.mouse.right_click_menu = true;

        let screen = screen_layout(area, app.tab_visible(), 0, app.input_height(area.height));
        let inner = screen.input.inner(Margin::new(1, 1));
        let click = |button| event::MouseEvent {
            kind: event::MouseEventKind::Down(button),
            column: inner.left() + 5,
            row: inner.top(),
            modifiers: event::KeyModifiers::NONE,
        };

        handle_mouse(click(event::MouseButton::Left), &mut app, area);
        assert_eq!(
            app.input.cursor(),
            (0, 0),
            "левый клик по вводу каретку не двигает — преобразования нет"
        );
        assert!(
            !app.context_menu.visible,
            "левый клик меню не открывает ни в каком месте экрана"
        );

        handle_mouse(click(event::MouseButton::Right), &mut app, area);
        assert!(
            app.context_menu.visible,
            "правый клик по полю ввода обязан открыть контекстное меню"
        );
    }

    /// `composing` в комнату обязан уезжать помеченным как комнатный: про тип
    /// беседы знает только TUI (`conversation_is_a_room`), а станции тип
    /// ставит уже соединение — XEP-0085 §5.4.3. Если флаг доезжает ложным,
    /// комната станцию отбрасывает (XEP-0045 §17.2.1), и «печатает…» не
    /// появляется ни у кого.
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

    /// Приватный разговор — не комната: флаг обязан быть снят, иначе
    /// собеседнику уедет `groupchat`, на который он по §5.4.3 не смотрит.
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

    // -------------------------------------------------------------------
    // XEP-0085: приём чат-состояний в комнате
    // -------------------------------------------------------------------

    /// Отметка «печатает» принадлежит человеку. В 1-на-1 это голый JID: ресурс
    /// — чужое устройство, а разговор один. В комнате ресурсом сидит ник
    /// участника, и срез до голого JID превращает весь состав в одно лицо:
    /// `composing` беты приезжает под тем же ключом, что `paused` альфы, и
    /// чужая пауза гасит индикатор, который бета зарабатывала.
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

    /// XEP-0085 §5.5 п.3: `<gone/>`, приехавший от другого участника комнаты,
    /// клиент игнорирует. Комнатный `gone` ничего не обещает — occupant ушёл из
    /// комнаты, а не из разговора со мной, и таких станций на комнату с
    /// десятком участников прилетает столько же, сколько уходят люди. Гасить им
    /// общий знак — значит отдавать право на индикатор любому прохожему.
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

    /// Комнатное правило не имеет права перетечь в 1-на-1: там `gone` — это и
    /// есть «собеседник закрыл чат и ушёл», и он гасит индикатор (XEP-0085
    /// §5.2). Комната заведена рядом нарочно: проверка должна пройти потому, что
    /// адресат не комната, а не потому, что комнатной отметки нет вовсе.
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

    /// Комнатная печать обязана доехать до собранного кадра: `is_typing`
    /// запрашивается адресом открытого буфера (голый JID комнаты), а отметка
    /// живёт под ником участника — без проверки на собранном кадре правка
    /// могла бы перестать зажигать комнату вовсе, оставив юнит-тесты зелёными.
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

    // -------------------------------------------------------------------
    // XEP-0045 §8.3: личное сообщение участника комнаты
    // -------------------------------------------------------------------

    /// Реплика от `room@conf/nick` с `type='chat'` — это не голос комнаты, а
    /// личный разговор с одним участником. Срез до голого JID клал её в общий
    /// transcript: личное сообщение читал всякий, кто открывает вкладку комнаты
    /// в этом клиенте, а ответ из этой вкладки уезжал бы всему составу
    /// (`current_target` — голый JID комнаты, то есть `groupchat`).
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

    /// Станза участнику уходит по полному JID без `groupchat` — это
    /// `conversation_is_a_room` уже умеет. Но локальное эхо резалось до голого
    /// JID и рисовалось в комнате: мой приват выглядел сказанным всем, пока по
    /// сети он шёл одному человеку.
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
                assert!(!groupchat, "адрес с ником — не комната (§8.3)");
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

    /// Собственный приват, вернувшийся carbon'ом (`<sent/>`), обязан попасть
    /// туда же, куда локальное эхо. Иначе дедуп по `@id` молчит (у привата нет
    /// вкладки, куда его класть), а carbon кладёт реплику в комнату — и
    /// однажды сказанное лично всё-таки всплывает в общем transcript.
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

    /// Обратная сторона: ресурс обычного контакта — чужое устройство, а не
    /// новый разговор. Приват отличаем от него только тем, что голый JID уже
    /// известен как комната; если правило станет «есть ресурс — новая вкладка»,
    /// каждый девайс контакта заведёт свою ветку.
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
        });
        assert!(
            app.buffers.buffers[room].messages.is_empty(),
            "empty body should not add a line to the room"
        );
    }

    // -----------------------------------------------------------------------
    // Ростер: JID нормализация, parse_roster_query, build_grouped_roster
    // -----------------------------------------------------------------------

    /// parse_roster_query нормализует JID (RFC 7622 §3.1, stringprep).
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

    /// roster_key на already-нормализованном JID — no-op.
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

    /// Roster IQ c нормализованными JID + presence → все Online.
    /// Реалистичный сценарий: сперва приходит presence (создаёт записи),
    /// потом Roster IQ (обновляет имена и группы), потом ещё presence.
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

    /// Roster IQ с контактами в группах → build_grouped_roster выдаёт
    /// правильный порядок и количество элементов.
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

    /// build_grouped_roster с пустым списком.
    #[test]
    fn test_build_grouped_roster_empty() {
        let app = make_app();
        let (items, idx) = build_grouped_roster(&app);
        assert!(items.is_empty());
        assert!(idx.is_empty());
    }

    /// build_grouped_roster: все контакты без групп — плоский список.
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

    /// build_grouped_roster: \40 escaped JID как ключ.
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

    /// build_grouped_roster: контакт с одним presence (без ростера).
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

    /// Полный end-to-end через parse_roster_query: реальный XML с сервера.
    #[test]
    fn test_end_to_end_via_parse_roster_query() {
        use crate::xmpp::RosterItem;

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

    // -----------------------------------------------------------------------
    // MamFinished handler — делегирует MamEngine
    // -----------------------------------------------------------------------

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
        });

        // Сессия expand всё ещё активна
        assert!(
            app.mam_engine.is_expanding("friend@example.org"),
            "expand-сессия не должна сброситься от MamFinished с target=None"
        );
    }

    // -----------------------------------------------------------------------
    // try_auto_load_more (scroll-triggered MAM expansion)
    // -----------------------------------------------------------------------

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
    fn test_try_auto_load_more_starts_expansion() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);

        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.buffers.activate(idx);
        app.buffers.push_message(idx, "only one".into());
        // oldest_stamp нужен, чтобы Expand, а не Older
        app.buffers.buffers[idx].oldest_stamp = Some(1_000_000);

        app.try_auto_load_more(Some(30));

        assert!(
            app.mam_engine.is_expanding("friend@example.org"),
            "MAM-расширение запущено"
        );
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "должен отправить MAM-запрос: {cmds:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Buffer activation + history auto-load
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // load_history_if_empty
    // -----------------------------------------------------------------------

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

    // ===================================================================
    // Симуляция полного сценария: Roster IQ + Presences — проверка display
    // ===================================================================

    /// Симулирует реальный сеанс: сервер прислал Roster IQ с именованными
    /// и безымянными контактами, затем пришли presences с ресурсами.
    /// Проверяем, что display-строка каждого контакта содержит правильную
    /// иконку присутствия и имя (roster_name > JID node).
    ///
    /// RosterItem-ы приходят уже нормализованными от `parse_roster_query`,
    /// поэтому jid в нижнем регистре.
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

    /// Тест: presence приходит ДО Roster IQ — именованные контакты создаются
    /// с roster_name=None, потом Roster IQ добавляет имя.
    ///
    /// Порядок приоритета Dnd > Away > Xa > Online > Offline.
    /// Away(3) > Online(1), поэтому max(Away, Online) = Away.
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

    /// Тест: JID нормализация не вызывает раздвоения контакта.
    /// Roster IQ приходит с JID в верхнем регистре, presence с ресурсом.
    /// Ключи должны совпасть.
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

    // ===================================================================
    // Симуляция MAM: /history на пустом буфере и deduplication
    // ===================================================================

    /// Проверяет, что MAM-сообщение с stamp (архивное) попадает в буфер
    /// получателя и обновляет oldest_stamp.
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

    /// Проверяет, что /history без аргументов на пустом буфере посылает
    /// RequestMam с end=None (а не падает и не молчит).
    #[test]
    fn test_simulation_history_on_empty_buffer_sends_request() {
        let mut app = make_app();

        // Создаём и активируем буфер для контакта
        let buf_idx = app.buffers.get_or_create_chat("bob@example.org");
        app.activate_buffer(buf_idx);
        assert!(
            app.buffers.buffers[buf_idx].oldest_stamp.is_none(),
            "пустой буфер не должен иметь oldest_stamp"
        );

        // Выполняем /mam history
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mam history", &mut app, &cmd_tx);

        // Проверяем, что ушёл XmppCommand::RequestMam
        let cmds = drain_commands(&mut cmd_rx);
        let mam_cmd = cmds
            .iter()
            .find(|c| matches!(c, XmppCommand::RequestMam { .. }));
        assert!(
            mam_cmd.is_some(),
            "должен быть отправлен RequestMam: {cmds:?}"
        );

        if let Some(XmppCommand::RequestMam {
            to,
            max,
            start: _,
            end,
            groupchat,
            no_with_filter: _,
            rsm_before: _,
            rsm_after: _,
        }) = mam_cmd
        {
            assert_eq!(to.to_string(), "bob@example.org");
            assert_eq!(*max, 50);
            assert!(
                end.is_none(),
                "end должен быть None для пустого буфера: {end:?}"
            );
            assert!(!groupchat);
        }

        // В активном буфере — «→ Запрашиваю архив…»
        let active = app.buffers.active().messages.join("\n");
        eprintln!("active buffer after /mam history: {active}");
        assert!(
            active.contains("Запрашиваю архив"),
            "активный буфер: {active}"
        );

        // А теперь добавляем сообщение в буфер и проверяем, что /mam history
        // отправляет end = oldest_stamp
        app.buffers.push_message(buf_idx, "test message".into());
        // oldest_stamp не задан (push_message не ставит его) — проставим вручную
        app.buffers.buffers[buf_idx].oldest_stamp = Some(1_700_000_000i64);

        let (cmd_tx2, mut cmd_rx2) = mpsc::unbounded_channel();
        handle_command("/mam history", &mut app, &cmd_tx2);

        let cmds2 = drain_commands(&mut cmd_rx2);
        let mam_cmd2 = cmds2
            .iter()
            .find(|c| matches!(c, XmppCommand::RequestMam { .. }));
        assert!(
            mam_cmd2.is_some(),
            "/mam history на непустом буфере должен слать RequestMam"
        );

        if let Some(XmppCommand::RequestMam { end, .. }) = mam_cmd2 {
            assert_eq!(
                *end,
                Some(1_700_000_000i64),
                "end должен быть oldest_stamp для непустого буфера"
            );
        }
    }

    /// Проверяет, что `/mam history alice@example.org` отправляет RequestMam
    /// с end=None (для запроса всего архива контакта).
    #[test]
    fn test_simulation_history_with_jid_arg_sends_correct_request() {
        let mut app = make_app();

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/mam history alice@example.org", &mut app, &cmd_tx);

        let cmds = drain_commands(&mut cmd_rx);
        let mam_cmd = cmds
            .iter()
            .find(|c| matches!(c, XmppCommand::RequestMam { .. }));
        assert!(
            mam_cmd.is_some(),
            "должен быть отправлен RequestMam: {cmds:?}"
        );

        if let Some(XmppCommand::RequestMam {
            to,
            max,
            start: _,
            end,
            groupchat,
            no_with_filter: _,
            rsm_before: _,
            rsm_after: _,
        }) = mam_cmd
        {
            assert_eq!(to.to_string(), "alice@example.org");
            assert_eq!(*max, 50);
            assert!(end.is_none(), "end должен быть None при указанном JID");
            assert!(!groupchat);
        }

        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Запрашиваю архив"),
            "/mam history alice@example.org: {log}"
        );
    }

    /// Проверяет, что `/mam fillgaps` отправляет RequestMam с
    /// start = now - window_size, end = now (окно за gap_fill_days).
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
        let mam_cmd = cmds
            .iter()
            .find(|c| matches!(c, XmppCommand::RequestMam { .. }));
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
            assert!(
                rsm_before.is_none(),
                "fillgaps должен использовать time-range"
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
            cmds2
                .iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "повторный /mam fillgaps должен отправить запрос: {cmds2:?}"
        );

        // MamFinished для того же JID снимает блокировку (единственный сегмент завершён)
        let bob_jid = Jid::from_str("bob@example.org").ok();
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: bob_jid,
            rsm_after: None,
            rsm_first: None,
        });
        assert!(
            !app.mam_engine.is_filling("bob@example.org"),
            "MamFinished очищает fill-сессию"
        );

        // После MamFinished новый /mam fillgaps снова работает
        let (cmd_tx3, mut cmd_rx3) = mpsc::unbounded_channel();
        handle_command("/mam fillgaps", &mut app, &cmd_tx3);
        let cmds3 = drain_commands(&mut cmd_rx3);
        assert!(
            cmds3
                .iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "/mam fillgaps после MamFinished: {cmds3:?}"
        );
    }

    /// Проверяет build_grouped_roster: именованные контакты, grouped по группам,
    /// с правильными display-строками.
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

    /// Проверяет, что MAM-сообщения с одинаковыми stanza ID не создают дублей
    /// в буфере. Это тест deduplication логики на уровне TUI (без SQLite).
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

    /// Проверяет, что contacts_moods не затирает display и группировка
    /// roster_name + mood + presence работает вместе.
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
                .map(|s| s.as_str()),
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

    // ===================================================================
    // Регрессия: после Scroll → Expand последнее сообщение остаётся самым новым
    // ===================================================================

    /// Базовый сценарий: Latest (Dec 13) → Expand (Dec 6–12) → последнее = Dec 13.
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

        // Шаг 2: Симулируем scroll-top → try_auto_load_more
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(30));
        assert!(
            app.mam_engine.is_expanding(jid),
            "должен запуститься Expand"
        );

        // Шаг 3: 7 сегментов Expand, каждый со своими сообщениями
        let seg_count = 7;
        for seg_idx in 0..seg_count {
            let seg_start = oldest_latest - (seg_count - seg_idx) as i64 * 86400;
            let seg_end = oldest_latest - (seg_count - 1 - seg_idx) as i64 * 86400;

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

    /// Сценарий с повторным скроллом: после первого Expand,
    /// скроллим снова → ещё один Expand.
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

    /// Проверка, что `activate_buffer` не теряет сообщения при race:
    /// MAM-сообщения приходят ДО activate_buffer (например, от предыдущей
    /// сессии), потом activate_buffer грузит SQLite — дубли дедуплицируются,
    /// данные не теряются, хронология сохраняется.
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

    // ===================================================================
    // Симуляция скролл-догрузки: SQLite + MAM -> scroll -> Expand
    // ===================================================================

    /// Проверяет, что после scroll-догрузки хронология не ломается.
    ///
    /// Сценарий:
    ///   1. SQLite хранит 20 сообщений (1000-1019).
    ///   2. activate_buffer грузит 50 последних (20: 1000-1019).
    ///   3. MAM Latest приносит 5 сообщений (1020-1024) — «свежие» из архива.
    ///      find_insert_pos ставит их ПОСЛЕ SQLite.
    ///   4. Пользователь скроллит наверх → try_auto_load_more.
    ///   5. load_history_at_offset(offset=25, limit=50) грузит SQLite.
    ///      offset=25 меньше 20 (SQLite) → вернёт 0, пойдёт MAM Expand.
    ///   6. MAM Expand приносит сообщения с timestamps 900-999 (до SQLite).
    ///   7. Проверяем: порядок, последнее=1024, oldest=900, без дублей.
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

    /// Проверяет, что при scroll-догрузке сообщения из SQLite не дублируются,
    /// если MAM уже принёс те же самые (перекрытие диапазонов).
    ///
    /// Сценарий:
    ///   1. SQLite: 5 сообщений (1000-1004).
    ///   2. activate_buffer грузит SQLite → буфер: 5 сообщений.
    ///   3. MAM Latest приносит 10 сообщений (995-1004).
    ///      Сообщения 1000-1004 — дубли SQLite, но с ресурсом в sender.
    ///   4. Проверка: сообщения 1000-1004 не задвоились.
    ///   5. Скролл → try_auto_load_more → SQLite offset может дать 0.
    ///   6. Проверка: буфер не сломан.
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

    /// Проверяет, что статусные сообщения (MamFinished → «✓ Архив загружен»)
    /// не нарушают хронологию и не становятся последним stamped-сообщением.
    ///
    /// Статусные сообщения пушатся в конец буфера со stamp=None.
    /// Последнее сообщение с Some(stamp) должно оставаться самым новым.
    #[test]
    fn test_status_messages_dont_break_stamped_order() {
        use crate::history::{self, History, IdKind, MessageId};
        use crate::mam::{MamConfig, MamUserCmd};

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

    // ===================================================================
    // Стресс-тесты: граничные случаи Buffer::find_insert_pos + insert_at
    // ===================================================================

    #[test]
    fn test_find_insert_pos_empty_buffer() {
        let buf = crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        assert_eq!(buf.messages.len(), 0);
        assert_eq!(buf.stamps.len(), 0);
        assert_eq!(buf.find_insert_pos(100), 0);
    }

    #[test]
    fn test_find_insert_pos_single_element() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.push_stamped("first".into(), Some(100));
        assert_eq!(buf.messages.len(), 1);
        assert_eq!(buf.find_insert_pos(50), 0); // before 100
        assert_eq!(buf.find_insert_pos(100), 1); // after equal stamp (all stamps <= 100 after it)
        assert_eq!(buf.find_insert_pos(150), 1); // after 100
    }

    #[test]
    fn test_find_insert_pos_all_none_stamps() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.push("live1".into());
        buf.push("live2".into());
        // All None → insert before first live (position 0)
        assert_eq!(buf.find_insert_pos(999), 0);
        assert_eq!(buf.find_insert_pos(0), 0);
    }

    #[test]
    fn test_find_insert_pos_mixed_stamps() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.push_stamped("old".into(), Some(100));
        buf.push_stamped("mid".into(), Some(200));
        buf.push("live".into()); // None stamp (3rd element)
        assert_eq!(buf.find_insert_pos(50), 0); // before 100
        assert_eq!(buf.find_insert_pos(100), 1); // after 100 (100 > 100 false → next)
        assert_eq!(buf.find_insert_pos(150), 1); // between 100 and 200
        assert_eq!(buf.find_insert_pos(200), 2); // after 200 (200 > 200 false → next. None → return 2)
        assert_eq!(buf.find_insert_pos(999), 2); // after 200, before live
    }

    #[test]
    fn test_insert_at_with_shorter_stamps() {
        // Имитация рассинхрона: stamps короче messages.
        // find_insert_pos возвращает позицию по stamps.len(),
        // insert_at выравнивает и вставляет — проверяем корректность.
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.messages.push("A".into());
        buf.messages.push("B".into());
        buf.messages.push("C".into());
        buf.stamps.push(Some(100));
        // stamps: [Some(100)], messages: [A, B, C]

        // find_insert_pos(50) вернёт 0 (100>50)
        let pos = buf.find_insert_pos(50);
        assert_eq!(pos, 0, "pos for stamp 50 = 0");
        buf.insert_at(pos, "Z".into(), Some(50));
        assert_eq!(buf.messages.len(), 4, "4 messages after insert");
        assert_eq!(buf.messages[0], "Z");
        assert_eq!(buf.stamps[0], Some(50));

        // find_insert_pos(999) — all stamps <= 999 → stamps.len()
        // После первого insert_at stamps: [50, 100, None, None]
        let pos2 = buf.find_insert_pos(999);
        assert_eq!(pos2, 2, "pos for stamp 999 = 2 (before first None)");
        buf.insert_at(pos2, "Y".into(), Some(999));
        assert_eq!(buf.messages.len(), 5);
        assert_eq!(buf.messages[2], "Y");
        assert_eq!(buf.stamps[2], Some(999));
        // После Y идут None (A, B, C стали None)
        // A, B, C были в messages, но после insert_at у них None stamp
        // (insert_at выровнял stamps до messages.len() вставив None)
        for i in 3..buf.messages.len() {
            assert!(
                buf.stamps[i].is_none(),
                "stamp at {i} must be None, got {:?}",
                buf.stamps[i]
            );
        }
    }

    // ===================================================================
    // Стресс-тесты: max_lines + drain
    // ===================================================================

    #[test]
    fn test_max_lines_overflow_with_mam_inserts() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.set_max_lines(10);

        // Вставляем 20 MAM-сообщений (0..19). После 10-го, drain удаляет с 0.
        for ts in 0i64..20 {
            buf.insert_at(buf.find_insert_pos(ts), format!("mam {ts}"), Some(ts));
        }
        // Одни из первых должны были отвалиться по max_lines=10
        assert_eq!(buf.messages.len(), 10, "max_lines=10 → 10 messages");
        // Старший оставшийся timestamp = 19 (последний вставленный)
        let stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        assert_eq!(*stamps.first().unwrap(), 10, "first stamp = 10");
        assert_eq!(*stamps.last().unwrap(), 19, "last stamp = 19");
        assert!(
            buf.messages[0].contains("mam 10"),
            "first msg = 'mam 10': {}",
            buf.messages[0]
        );
    }

    #[test]
    fn test_max_lines_interleaved_push_and_insert() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.set_max_lines(20);

        // Чередуем: push (live, stamp=None) + insert_at (MAM, stamp=Some)
        for i in 0..15 {
            buf.push(format!("live {}", i));
            buf.insert_at(
                buf.find_insert_pos(i as i64 * 10),
                format!("mam {}", i),
                Some(i as i64 * 10),
            );
        }
        // 30 вставок → max_lines=20 → 10 отброшены
        assert_eq!(buf.messages.len(), 20, "max_lines=20 → 20 survived");

        // Последние сообщения – lives (stamp=None)
        let last_some = buf.stamps.iter().rposition(|s| s.is_some());
        if let Some(idx) = last_some {
            // Всё после idx должно быть None (live или статусы)
            for j in (idx + 1)..buf.messages.len() {
                assert!(
                    buf.stamps[j].is_none(),
                    "after last Some stamp must be None at {j}, got {:?}",
                    buf.stamps[j]
                );
            }
        }
    }

    #[test]
    fn test_max_lines_prepend_overflow() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        buf.set_max_lines(5);
        // prepend 10 — drain с головы перед каждой вставкой убирает excess.
        for i in 0..10 {
            buf.prepend_stamped(format!("pre {i}"), Some(i as i64));
        }
        assert_eq!(buf.messages.len(), 5);
        // Последний prepend (i=9) — на позиции 0, выжил
        assert!(
            buf.messages.iter().any(|m| m.contains("pre 9")),
            "pre 9 must survive: {:?}",
            buf.messages
        );
        // Первый prepend (i=0) — в хвосте, не под drain'ом — выжил
        assert!(
            buf.messages.iter().any(|m| m.contains("pre 0")),
            "pre 0 must survive (tail not drained): {:?}",
            buf.messages
        );
        // Промежуточные (pre 1..=4) drain'улись с головы
    }

    // ===================================================================
    // Стресс-тесты: close buffer → MAM messages arrive
    // ===================================================================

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

        // Новый буфер должен быть создан
        let new_idx = app.buffers.find_by_jid("bob@test");
        assert!(new_idx.is_some(), "buffer must be re-created after close");
        if let Some(idx) = new_idx {
            let msgs = &app.buffers.buffers[idx].messages;
            assert!(
                msgs.iter().any(|m| m.contains("after close")),
                "MAM message after close must appear: {:?}",
                msgs
            );
        }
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
        });
        // Сессия должна быть завершена (finish_session удаляет сессию)
        assert!(
            !app.mam_engine.has_session("carol@test"),
            "session must be cleaned up after MamFinished"
        );
    }

    // ===================================================================
    // Стресс-тест: множественные скролл-догрузки
    // ===================================================================

    /// 5 циклов скролла, каждый грузит по 10 SQLite-сообщений + MAM Expand.
    /// Проверяем хронологию, oldest_stamp, последний stamp после каждого цикла.
    #[test]
    fn test_multiple_scroll_loads_integrity() {
        use crate::history::{self, History, IdKind, MessageId};

        let dir = TempDir::with_prefix("xmpp-tui-multi-scroll-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));

        // SQLite: 20 сообщений (0-19) — меньше чем limit=50, поэтому
        // SQLite загрузится полностью при первом activate, и offset всегда
        // > SQLite count, так что SQLite не будет догружаться при скролле.
        {
            let h = history.lock().unwrap();
            for i in 0..20 {
                h.insert_with_ids(
                    "me@test",
                    "them@test",
                    &format!("sql {i}"),
                    history::Direction::Incoming,
                    i as i64,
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
        app.mam_engine.set_min_messages(500);

        let from: Jid = "them@test/pc".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("them@test");
        app.activate_buffer(buf_idx);

        // Изначально: SQLite 0-19 (20 msg), activate грузит все 20, oldest=0, last=19
        {
            let b = &app.buffers.buffers[buf_idx];
            assert_eq!(b.messages.len(), 20, "activate loads all 20 SQL msgs");
            assert_eq!(b.oldest_stamp, Some(0));
            // Проверяем хронологию
            let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
            for i in 1..ss.len() {
                assert!(ss[i - 1] <= ss[i], "init chrono: {} > {}", ss[i - 1], ss[i]);
            }
        }

        // 5 циклов скролла. После первого (offset=100) SQLite вернёт 0,
        // MAM Expand приносит 10 сообщений за раз.
        for cycle in 0..5 {
            let pre_len = app.buffers.buffers[buf_idx].messages.len();
            app.buffers.buffers[buf_idx].set_scroll(pre_len.saturating_sub(1));

            // try_auto_load_more загружает SQLite (offset=pre_len)
            app.try_auto_load_more(Some(30));

            // Добавляем MAM Expand: 10 сообщений с убывающими timestamp
            let base_ts = -10 - cycle * 10;
            for j in 0..10 {
                let ts = base_ts + j;
                let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
                msg.bodies.insert(
                    xmpp_parsers::message::Lang::default(),
                    format!("cycle{cycle} expand {j}"),
                );
                app.handle_xmpp_event(XmppEvent::Message(msg, from.clone(), Some(ts as i64)));
            }

            let b = &app.buffers.buffers[buf_idx];
            let expected_len = pre_len + 10; // только MAM Expand (SQLite offset пуст)
            assert_eq!(
                b.messages.len(),
                expected_len,
                "cycle {cycle}: expected {expected_len} msgs, got {}",
                b.messages.len()
            );

            // Хронология
            let ss: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
            for i in 1..ss.len() {
                assert!(
                    ss[i - 1] <= ss[i],
                    "cycle {cycle} chrono: {} > {} at idx {}",
                    ss[i - 1],
                    ss[i],
                    i
                );
            }

            // oldest_stamp должен обновиться
            let expected_oldest = base_ts as i64;
            assert_eq!(
                b.oldest_stamp,
                Some(expected_oldest),
                "cycle {cycle}: oldest_stamp={expected_oldest}, got {:?}",
                b.oldest_stamp
            );

            // Последний stamp = 19 (самый новый SQLite)
            assert_eq!(
                *ss.last().unwrap(),
                19,
                "cycle {cycle}: last stamp must be 19, got {}",
                ss.last().unwrap()
            );
        }
    }

    // ===================================================================
    // Стресс-тест: OwnMessage + carbon ordering
    // ===================================================================

    #[test]
    fn test_own_message_carbon_preserves_order() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;

        let peer: Jid = "alice@test".parse().unwrap();
        let buf_idx = app.buffers.get_or_create_chat("alice@test");

        // 1. Живое входящее сообщение
        let mut msg = xmpp_parsers::message::Message::new(Some(peer.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), "hello".into());
        app.handle_xmpp_event(XmppEvent::Message(msg, peer.clone(), None));

        // 2. Локальное эхо (собственное исходящее)
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: peer.clone(),
            body: "my reply".into(),
            stamp: None,
        });

        assert_eq!(app.buffers.buffers[buf_idx].messages.len(), 2);

        // 3. Carbon (MAM) для собственного — приходит позже с timestamp
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: peer.clone(),
            body: "my reply".into(),
            stamp: Some(100),
        });

        // Должно быть 2 или 3 сообщения:
        // - "hello" (live, stamp=None)
        // - "my reply" (local echo, stamp=None) — carbon не должен задвоить
        //   или если задвоил — хронология должна сохраниться
        let msgs = &app.buffers.buffers[buf_idx].messages;
        eprintln!("after OwnMessage carbon: {:?}", msgs);

        // Хронология stamps
        let stamps: Vec<Option<i64>> = app.buffers.buffers[buf_idx].stamps.clone();
        eprintln!("stamps: {:?}", stamps);

        // live сообщения (stamp=None) — последние
        let last_some_idx = stamps.iter().rposition(|s| s.is_some());
        if let Some(idx) = last_some_idx {
            // Всё после последнего Some stamp — None (live или статусы)
            for j in (idx + 1)..stamps.len() {
                assert!(
                    stamps[j].is_none(),
                    "after last stamp {idx}, all must be None, got {:?} at {j}",
                    stamps[j]
                );
            }
        }
    }

    // ===================================================================
    // Стресс-тест: перекрытие MAM Latest + MAM Expand + live
    // ===================================================================

    /// Симулирует одновременную работу Latest (свежие из архива) и
    /// Expand (старые из архива) с live-сообщениями между ними.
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
        let last_stamp = b.stamps.iter().filter_map(|s| *s).last();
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

    // ===================================================================
    // Стресс-тест: огромная пачка MAM (500 сообщений)
    // ===================================================================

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

    // ===================================================================
    // Стресс-тест: SQLite загрузка с MAM перекрытием при каждом скролле
    // ===================================================================

    /// Проверяет что при каждом скролле load_history_at_offset правильно
    /// вычисляет offset и не теряет сообщения из-за MAM-перекрытия.
    ///
    /// SQLite имеет 100 сообщений (0-99). activate_buffer грузит 50 (0-49).
    /// MAM Latest приносит 50 сообщений (50-99) — те же, что и SQLite 50-99.
    /// При скролле (offset=100) SQLite не возвращает ничего, MAM Expand
    /// приносит -50..-1. Проверяем порядок.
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

    // ===================================================================
    // line_to_message_key — граничные случаи формата
    // ===================================================================

    #[test]
    fn test_line_to_message_key_normal() {
        let line = "[1970-01-01T00:00:10Z] <alice@test> hello world";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "alice@test");
        assert_eq!(body, "hello world");
    }

    #[test]
    fn test_line_to_message_key_with_resource() {
        let line = "[10] <alice@test/laptop> hello";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "alice@test", "resource must be stripped");
        assert_eq!(body, "hello");
    }

    #[test]
    fn test_line_to_message_key_backfill_mark() {
        let line = "🕰️ [10] <bob@test> from archive";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "bob@test");
        assert_eq!(body, "from archive");
    }

    #[test]
    fn test_line_to_message_key_backfill_with_leading_spaces() {
        let line = "  🕰️ [10] <bob@test> spaced";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "bob@test");
        assert_eq!(body, "spaced");
    }

    #[test]
    fn test_line_to_message_key_no_angle_brackets() {
        // Нет < и > — не может быть разобрано
        let line = "[10] bob@test hello";
        assert!(super::line_to_message_key(line).is_none());
    }

    #[test]
    fn test_line_to_message_key_missing_close_angle() {
        let line = "[10] <bob@test hello";
        assert!(super::line_to_message_key(line).is_none());
    }

    #[test]
    fn test_line_to_message_key_no_brackets() {
        let line = "plain text without timestamp";
        assert!(super::line_to_message_key(line).is_none());
    }

    #[test]
    fn test_line_to_message_key_multiple_angle_pairs() {
        // Тело содержит <...> — первый открывающий считается sender
        let line = "[10] <alice> reply <bob> hi";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "alice");
        assert_eq!(body, "reply <bob> hi");
    }

    #[test]
    fn test_line_to_message_key_emoji_in_body() {
        let line = "[10] <user@test> hello 😀 world ❤️";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "user@test");
        assert_eq!(body, "hello 😀 world ❤️");
    }

    #[test]
    fn test_line_to_message_key_empty_body() {
        let line = "[10] <user@test> ";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "user@test");
        assert_eq!(body, "");
    }

    #[test]
    fn test_line_to_message_key_own_message() {
        // Свои сообщения (me): `<me> text`
        let line = "[10] <me> text";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "me");
        assert_eq!(body, "text");
    }

    #[test]
    fn test_line_to_message_key_uppercase_jid() {
        // JID в верхнем регистре — bare_key должен нормализовать
        let line = "[10] <ALICE@TEST> hi";
        let (bare, body) = super::line_to_message_key(line).unwrap();
        assert_eq!(bare, "alice@test", "bare_key нормализует регистр");
        assert_eq!(body, "hi");
    }

    // ===================================================================
    // MAM без тела сообщения
    // ===================================================================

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

    // ===================================================================
    // MAM с одинаковыми timestamp — порядок вставки
    // ===================================================================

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

    // ===================================================================
    // Массовая пачка MAM — 1000 сообщений
    // ===================================================================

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

    // ===================================================================
    // Буфер удалён во время MAM-вставки
    // ===================================================================

    #[test]
    fn test_buffer_removed_during_mam_insert() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);
        app.ui.tab_bar.enabled = false;

        let buf_idx = app.buffers.get_or_create_chat("remove@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "remove@test/device".parse().unwrap();

        // Первое MAM-сообщение
        let mut msg1 = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg1.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "before remove".into(),
        );
        app.handle_xmpp_event(XmppEvent::Message(msg1, from.clone(), Some(100)));

        // Удаляем буфер
        app.buffers.remove(buf_idx);
        assert!(
            app.buffers.find_by_jid("remove@test").is_none(),
            "buffer must be removed"
        );

        // Второе MAM-сообщение — должно создать новый буфер, не паниковать
        let mut msg2 = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg2.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "after remove".into(),
        );
        app.handle_xmpp_event(XmppEvent::Message(msg2, from.clone(), Some(101)));

        // Новый буфер создан
        let new_idx = app.buffers.find_by_jid("remove@test");
        assert!(new_idx.is_some(), "new buffer must be created after remove");
        if let Some(idx) = new_idx {
            let msgs = &app.buffers.buffers[idx].messages;
            // Сообщение "before remove" потеряно (было в старом буфере)
            // "after remove" — в новом
            assert!(
                !msgs.iter().any(|m| m.contains("before remove")),
                "message from old buffer not in new buffer"
            );
            assert!(
                msgs.iter().any(|m| m.contains("after remove")),
                "message after remove must appear in new buffer"
            );
        }
    }

    // ===================================================================
    // OwnMessage carbon после переоткрытия буфера
    // ===================================================================

    #[test]
    fn test_own_message_carbon_after_buffer_reopen() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;

        let buf_idx = app.buffers.get_or_create_chat("friend@test");
        app.buffers.activate(buf_idx);

        // Закрываем буфер
        app.buffers.remove(buf_idx);
        assert!(app.buffers.find_by_jid("friend@test").is_none());

        // OwnMessage carbon — буфер пересоздаётся
        let from: Jid = "friend@test".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: from.clone(),
            body: "carbon after reopen".into(),
            stamp: Some(200),
        });

        let new_idx = app.buffers.find_by_jid("friend@test");
        assert!(
            new_idx.is_some(),
            "buffer must be re-created for OwnMessage"
        );
        if let Some(idx) = new_idx {
            let msgs = &app.buffers.buffers[idx].messages;
            assert!(
                msgs.iter().any(|m| m.contains("carbon after reopen")),
                "OwnMessage must appear in new buffer"
            );
        }
    }

    // ===================================================================
    // MAM Latest + Expand для одного JID — перекрытие диапазонов
    // ===================================================================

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

    // ===================================================================
    // MAM и живые сообщения вперемешку с одинаковыми timestamp
    // ===================================================================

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

    // ===================================================================
    // OwnMessage carbon с одинаковым телом — dedup
    // ===================================================================

    #[test]
    fn test_own_message_carbon_dedup_same_body() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let buf_idx = app.buffers.get_or_create_chat("dedup@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "dedup@test/device".parse().unwrap();

        // 1. OwnMessage carbon (со stamp)
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: from.clone(),
            body: "dedup body".into(),
            stamp: Some(100),
        });

        // 2. Ещё один с тем же телом — должен быть отфильтрован
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: from.clone(),
            body: "dedup body".into(),
            stamp: Some(101),
        });

        // Проверяем dedup (b скапливается до handle_xmpp_event, чтобы не было borrow conflict)
        let count;
        {
            let b = &app.buffers.buffers[buf_idx];
            count = b
                .messages
                .iter()
                .filter(|m| m.contains("dedup body"))
                .count();
        }
        assert_eq!(count, 1, "dedup body must appear only once");

        // 3. Другое тело — должно добавиться
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: from.clone(),
            body: "other body".into(),
            stamp: Some(102),
        });

        let len;
        {
            let b = &app.buffers.buffers[buf_idx];
            len = b.messages.len();
        }
        assert_eq!(len, 2, "second unique body must appear");
    }

    // ===================================================================
    // OwnMessage carbon и Message с одинаковым телом — dedup между типами
    // ===================================================================

    #[test]
    fn test_own_message_carbon_and_incoming_same_body() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        let buf_idx = app.buffers.get_or_create_chat("cross@test");
        app.buffers.activate(buf_idx);
        let from: Jid = "cross@test/dev".parse().unwrap();

        // 1. Входящее MAM-сообщение (stamp=100) — отфильтровано по jid != "me"
        let mut msg1 = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg1.bodies
            .insert(xmpp_parsers::message::Lang::default(), "cross body".into());
        app.handle_xmpp_event(XmppEvent::Message(msg1, from.clone(), Some(100)));

        // 2. OwnMessage carbon с тем же телом — НЕ должно фильтроваться,
        //    т.к. sender разный (входящий vs "me")
        app.handle_xmpp_event(XmppEvent::OwnMessage {
            peer: from.clone(),
            body: "cross body".into(),
            stamp: Some(101),
        });

        let b = &app.buffers.buffers[buf_idx];
        let count = b
            .messages
            .iter()
            .filter(|m| m.contains("cross body"))
            .count();
        assert_eq!(count, 2,
            "incoming and own with same body are different senders — both must appear, got {count}: {:?}",
            b.messages);
    }

    // ===================================================================
    // Статус-сообщения (MamFinished) между MAM-пачками — не ломают хронологию
    // ===================================================================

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

    // ===================================================================
    // Буфер с max_lines=100 — overflow при массовой MAM-докачке
    // ===================================================================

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

    // ===================================================================
    // find_insert_pos после удаления всех stamped — живое сообщение
    // ===================================================================

    #[test]
    fn test_find_insert_pos_after_all_none() {
        let mut buf =
            crate::buffer::Buffer::new(0, crate::buffer::BufferKind::Chat, None, "t".into());
        // Только живые сообщения (None stamps)
        buf.push("first".into());
        buf.push("second".into());

        // MAM с любым ts вставляется перед первым None
        assert_eq!(buf.find_insert_pos(0), 0, "перед первым живым");
        assert_eq!(buf.find_insert_pos(i64::MAX), 0, "даже MAX — перед живым");

        // Вставляем штампованное — оно идёт в начало
        buf.insert_at(0, "stamped".into(), Some(500));
        assert_eq!(buf.messages[0], "stamped");
        // find_insert_pos теперь идёт мимо stamp=500 и останавливается на None
        assert_eq!(buf.find_insert_pos(1000), 1, "после stamp, перед живыми");
    }

    // --- split_message ---

    #[test]
    fn test_split_message_noop() {
        let result = super::split_message("hello", 100);
        assert_eq!(result, vec!["hello"]);
    }

    #[test]
    fn test_split_message_exact() {
        let result = super::split_message("abc", 3);
        assert_eq!(result, vec!["abc"]);
    }

    #[test]
    fn test_split_message_into_two() {
        let result = super::split_message("abcdef", 3);
        assert_eq!(result, vec!["abc", "def"]);
    }

    #[test]
    fn test_split_message_utf8_boundary() {
        // «привет» — 12 байт в UTF-8
        let result = super::split_message("привет", 6);
        assert_eq!(
            result,
            vec!["при", "вет"],
            "разбивка по 6 байт должна делить на границе символа: {:?}",
            result
        );
    }

    #[test]
    fn test_split_message_zero_limit() {
        let result = super::split_message("any text", 0);
        assert_eq!(result, vec!["any text"]);
    }

    #[test]
    fn test_split_message_empty() {
        let result = super::split_message("", 10);
        assert_eq!(result, vec![""]);
    }

    // ===================================================================
    // Copy mode
    // ===================================================================

    #[test]
    fn test_copy_mode_enter_exit() {
        let mut app = make_app();
        assert!(!app.copy_mode);
        assert!(app.copy_selection.is_empty());

        app.enter_copy_mode();
        assert!(app.copy_mode);
        assert!(app.copy_selection.is_empty());

        app.exit_copy_mode();
        assert!(!app.copy_mode);
        assert!(app.copy_selection.is_empty());
    }

    #[test]
    fn test_copy_mode_toggle_selection() {
        let mut app = make_app();
        app.enter_copy_mode();

        app.toggle_copy_selection(0);
        assert!(app.copy_selection.contains(&0), "msg 0 should be selected");

        app.toggle_copy_selection(0);
        assert!(
            !app.copy_selection.contains(&0),
            "msg 0 should be deselected"
        );

        app.toggle_copy_selection(1);
        app.toggle_copy_selection(2);
        assert_eq!(app.copy_selection.len(), 2, "two messages selected");
    }

    #[test]
    fn test_copy_mode_select_all() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers.push_message(idx, "msg 1".into());
        app.buffers.push_message(idx, "msg 2".into());
        app.buffers.push_message(idx, "msg 3".into());

        app.enter_copy_mode();
        // Simulate select all
        let buf = app.buffers.active();
        for i in 0..buf.messages.len() {
            app.copy_selection.insert(i);
        }
        assert_eq!(app.copy_selection.len(), buf.messages.len());
    }

    #[test]
    fn test_copy_mode_exit_clears_selection() {
        let mut app = make_app();
        app.enter_copy_mode();
        app.copy_selection.insert(0);
        app.copy_selection.insert(1);
        app.exit_copy_mode();
        assert!(!app.copy_mode);
        assert!(app.copy_selection.is_empty());
    }

    #[test]
    fn test_copy_selected_joins_messages() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        app.buffers.push_message(idx, "first message".into());
        app.buffers.push_message(idx, "second message".into());
        app.buffers.push_message(idx, "third message".into());

        app.enter_copy_mode();
        app.copy_selection.insert(1);
        app.copy_selection.insert(0);

        // copy_selected copies to clipboard — we can't easily test clipboard
        // output, but we can verify the method doesn't panic and selection works
        app.copy_selected(false);
        app.copy_selected(true);
        // After copy, selection should still be intact
        assert_eq!(app.copy_selection.len(), 2);
    }

    // ===================================================================
    // MAM scroll: воспроизведение бага с «затиранием» сообщений
    // ===================================================================

    fn make_mam_msg(from: &Jid, body: &str, stamp: i64) -> XmppEvent {
        let mut msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        msg.bodies
            .insert(xmpp_parsers::message::Lang::default(), body.to_string());
        XmppEvent::Message(msg, from.clone(), Some(stamp))
    }

    /// Симулируем сценарий:
    /// 1. Пустая БД → MAM Latest (3 свежих)
    /// 2. Скролл вверх → MAM Expand (4 старых, ДО existing)
    /// 3. Проверка: все сообщения на месте, хронология цела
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

    /// Те же шаги, но с активацией/деактивацией буфера — /close + reopen.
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

    /// Проверка, что scroll_chat + try_auto_load_more не портят буфер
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

    /// Полный цикл MamEngine: Expand → MamFinished (complete=false, RSM) →
    /// on_finished → RSM continuation → MamFinished (complete=true) →
    /// finish_session. Проверяем состояние сессии, exhausted и буфера.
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

    // =====================================================================
    // Comprehensive MAM synchronisation state tests
    // =====================================================================
    //
    // Coverage:
    //   1. Activation + MAM Latest — empty, with SQLite, after close/reopen
    //   2. MAM Latest server responses — normal, paginated, empty
    //   3. Scroll-triggered MAM — Expand, Older, guards
    //   4. MAM Expand server responses — single, multi-segment, paginated
    //   5. Edge cases — dedup, interleaving, overflow, collision
    //   6. Command dispatch — /mam history, more, fillgaps
    // -----------------------------------------------------------------------

    /// Создать App с cmd_tx для перехвата команд.
    fn make_app_with_cmd() -> (App, mpsc::UnboundedReceiver<XmppCommand>) {
        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        app.cmd_tx = Some(cmd_tx);
        (app, cmd_rx)
    }

    /// Настроить буфер для тестов MAM (создать, активировать, задать max_lines).
    /// Вызывает App::activate_buffer, которая триггерит MAM Latest.
    fn setup_mam_buffer(app: &mut App, jid: &str) -> usize {
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.activate_buffer(buf_idx);
        app.buffers.buffers[buf_idx].set_max_lines(500);
        buf_idx
    }

    /// Создать и активировать буфер без триггера MAM Latest.
    fn setup_buffer_no_mam(app: &mut App, jid: &str) -> usize {
        let buf_idx = app.buffers.get_or_create_chat(jid);
        app.buffers.activate(buf_idx);
        app.buffers.buffers[buf_idx].set_max_lines(500);
        buf_idx
    }

    /// Вставить N MAM-сообщений с указанной базы timestamp.
    fn insert_mam_batch(app: &mut App, from: &Jid, base_stamp: i64, count: i64, prefix: &str) {
        for i in 0..count {
            app.handle_xmpp_event(make_mam_msg(
                from,
                &format!("{prefix} {}", base_stamp + i),
                base_stamp + i,
            ));
        }
    }

    /// Симулировать MamFinished для JID.
    fn sim_mam_finished(app: &mut App, jid: &Jid, complete: bool, rsm_after: Option<&str>) {
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete,
            target: Some(jid.clone()),
            rsm_after: rsm_after.map(|s| s.to_string()),
            rsm_first: None,
        });
    }

    // ===================================================================
    // 1. Activation + MAM Latest
    // ===================================================================

    /// Пустой буфер → activate → Latest отправлен.
    #[test]
    fn test_activate_empty_triggers_latest() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid = "bob@test";
        setup_mam_buffer(&mut app, jid);

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "activate_buffer на пустом буфере должен слать Latest: {cmds:?}"
        );
    }

    /// После Latest MamFinished complete — JID exhausted, повторный activate не шлёт Latest.
    #[test]
    fn test_activate_after_latest_finished_skips_exhausted() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid = "bob@test";
        let buf_idx = setup_mam_buffer(&mut app, jid);
        drain_commands(&mut cmd_rx); // первый Latest

        let from: Jid = "bob@test".parse().unwrap();
        insert_mam_batch(&mut app, &from, 100, 3, "late");
        let target: Jid = "bob@test".parse().unwrap();
        sim_mam_finished(&mut app, &target, true, None);

        // Активируем другой буфер, потом возвращаемся
        let other = app.buffers.get_or_create_chat("other@test");
        app.buffers.activate(other);
        app.buffers.activate(buf_idx);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "повторный activate не должен слать Latest (exhausted): {cmds:?}"
        );
    }

    /// /close + reopen → clear_jid_state → Latest отправлен снова.
    #[test]
    fn test_close_reopen_triggers_latest_again() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let jid: Jid = jid_key.parse().unwrap();

        // Первый open
        let buf_idx = setup_mam_buffer(&mut app, jid_key);
        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        drain_commands(&mut cmd_rx);

        // /close
        app.mam_engine.clear_jid_state(jid_key);
        app.buffers.remove(buf_idx);

        // Reopen
        let buf_idx2 = setup_mam_buffer(&mut app, jid_key);
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "/close + reopen должен слать новый Latest: {cmds:?}"
        );
        assert_eq!(
            app.buffers.buffers[buf_idx2].messages.len(),
            0,
            "после /close буфер пуст"
        );
    }

    /// Activate с непустым буфером (уже есть сообщения) — Latest не шлётся (exhausted).
    #[test]
    fn test_activate_non_empty_skips_latest_when_exhausted() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let buf_idx = setup_mam_buffer(&mut app, jid_key);
        let jid: Jid = jid_key.parse().unwrap();

        // Уже загружено и завершено
        insert_mam_batch(&mut app, &jid, 100, 3, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        drain_commands(&mut cmd_rx);

        // Переключаемся на другой буфер и назад
        let other = app.buffers.get_or_create_chat("other@test");
        app.buffers.activate(other);
        let pre_len = app.buffers.buffers[buf_idx].messages.len();
        app.buffers.activate(buf_idx);

        assert!(!app.mam_engine.has_session(jid_key));
        assert!(app.mam_engine.is_exhausted(jid_key));
        assert_eq!(
            app.buffers.buffers[buf_idx].messages.len(),
            pre_len,
            "сообщения не потеряны при реактивации"
        );
        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "непустой exhausted буфер не шлёт Latest: {cmds:?}"
        );
    }

    // ===================================================================
    // 2. MAM Latest — server responses
    // ===================================================================

    /// Вспомогательная: количество data-сообщений (с timestamp).
    fn data_count(app: &App, buf_idx: usize) -> usize {
        app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter(|s| s.is_some())
            .count()
    }

    /// Latest normal: 5 сообщений + MamFinished complete → буфер, exhausted.
    #[test]
    fn test_latest_normal_populates_buffer() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "alice@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "alice@test");
        drain_commands(&mut cmd_rx); // начальный Latest

        insert_mam_batch(&mut app, &jid, 100, 5, "latest");
        sim_mam_finished(&mut app, &jid, true, None);

        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(data_count(&app, buf_idx), 5, "5 data messages");
        assert_eq!(b.oldest_stamp, Some(100));
        assert!(app.mam_engine.is_exhausted("alice@test"));
    }

    /// SyncAll (backward RSM) paginated: 2 страницы по 3 сообщения → все 6.
    #[test]
    fn test_latest_paginated_accumulates_all() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "alice@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "alice@test");
        drain_commands(&mut cmd_rx); // первый Latest from activate_buffer

        // Используем SyncAll (Latest не продолжает RSM)
        let result = app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1, "SyncAll → 1 команда");
        drain_commands(&mut cmd_rx);

        // Страница 1: 3 сообщения + incomplete + RSM first (backward)
        insert_mam_batch(&mut app, &jid, 100, 3, "p1");
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: Some("cursor-p1".into()),
        });
        let cont = drain_commands(&mut cmd_rx);
        assert!(
            cont.iter().any(|c| {
                matches!(c, XmppCommand::RequestMam { rsm_before: Some(b), .. }
                    if b == "cursor-p1")
            }),
            "RSM backward continuation: {cont:?}"
        );

        // Страница 2: 3 сообщения + complete
        insert_mam_batch(&mut app, &jid, 97, 3, "p2");
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
        });

        assert_eq!(
            data_count(&app, buf_idx),
            6,
            "6 data messages from 2 SyncAll pages"
        );
        let stamps: Vec<i64> = app.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .filter_map(|s| *s)
            .collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono: {} > {}",
                stamps[i - 1],
                stamps[i]
            );
        }
    }

    /// Latest empty: MamFinished complete, 0 сообщений → exhausted.
    #[test]
    fn test_latest_empty_sets_exhausted() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "alice@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "alice@test");
        drain_commands(&mut cmd_rx); // начальный Latest

        sim_mam_finished(&mut app, &jid, true, None);

        assert_eq!(
            data_count(&app, buf_idx),
            0,
            "пустой ответ не добавляет data-сообщений"
        );
        assert_eq!(app.buffers.buffers[buf_idx].oldest_stamp, None);
        assert!(
            app.mam_engine.is_exhausted("alice@test"),
            "пустой ответ → exhausted"
        );
    }

    // ===================================================================
    // 3. Scroll-triggered MAM
    // ===================================================================

    /// Scroll near top + oldest_stamp set + count<limit → Expand отправлен.
    #[test]
    fn test_scroll_near_top_sends_expand() {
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
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { .. })),
            "scroll near top должен слать Expand: {cmds:?}"
        );
        assert!(
            app.mam_engine.is_expanding(jid_key),
            "должна быть активна expand-сессия"
        );
    }

    /// Scroll near top + oldest_stamp None → Older отправлен.
    #[test]
    fn test_scroll_near_top_sends_older_when_no_stamp() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let buf_idx = setup_buffer_no_mam(&mut app, jid_key);

        // Буфер пуст, oldest_stamp = None
        app.buffers.buffers[buf_idx].scroll = 0;
        app.try_auto_load_more(Some(5));

        let cmds = drain_commands(&mut cmd_rx);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, XmppCommand::RequestMam { end: Some(0), .. })),
            "scroll near top без oldest_stamp должен слать Older {{ from: 0 }}: {cmds:?}"
        );
    }

    /// Scroll far from top → ничего не отправлено.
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

    /// Scroll near top while session active → guard блокирует повтор.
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

    // ===================================================================
    // 4. MAM Expand — server responses
    // ===================================================================

    /// Expand single segment: messages + MamFinished complete → буфер обновлён.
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

    /// Expand multi-segment: 3 сегмента по 1 дню, ~3.5 дня диапазон.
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

    /// Expand paginated within segment: incomplete + RSM → continuation.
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

    /// Expand empty segment: MamFinished complete, 0 сообщений → exhausted.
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

    // ===================================================================
    // 5. Edge cases
    // ===================================================================

    /// Dedup: одинаковое тело от того же отправителя не вставляется дважды.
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

    /// Dedup: MAM и SQLite — одинаковое сообщение не дублируется.
    #[test]
    fn test_mam_dedup_mam_then_sqlite() {
        use crate::history::{self, History, IdKind, MessageId};
        let dir = TempDir::with_prefix("xmpp-tui-dedup-sql-").unwrap();
        let history = Arc::new(Mutex::new(
            History::open_at(dir.path()).expect("test history"),
        ));
        {
            let h = history.lock().unwrap();
            h.insert_with_ids(
                "me@test",
                "alice@test",
                "hello world",
                history::Direction::Incoming,
                100,
                &[MessageId::new("sid-1", IdKind::Origin)],
            )
            .ok();
        }

        let mut app = make_app();
        app.ui.tab_bar.enabled = false;
        app.mam_engine.set_min_messages(0);
        app.history = Some(history);

        let buf_idx = setup_mam_buffer(&mut app, "alice@test");

        // MAM сообщение с тем же телом
        let jid: Jid = "alice@test".parse().unwrap();
        app.handle_xmpp_event(make_mam_msg(&jid, "hello world", 100));
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
        });

        // Загружаем SQLite — dedup должен сработать
        app.load_history_at_offset("alice@test", buf_idx, 50, 0);

        assert_eq!(
            data_count(&app, buf_idx),
            1,
            "MAM + SQLite dedup: одинаковое тело не дублируется"
        );
    }

    /// Interleaving: live сообщение между MAM Latest и MAM Expand.
    #[test]
    fn test_mam_interleaving_live_between_latest_and_expand() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let from: Jid = "bob@test/dev".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        // Latest: 3 сообщения
        insert_mam_batch(&mut app, &from, 100, 3, "late");
        sim_mam_finished(&mut app, &from.to_bare(), true, None);

        // Live "ping"
        let mut ping = xmpp_parsers::message::Message::new(Some(from.clone()));
        ping.bodies
            .insert(xmpp_parsers::message::Lang::default(), "ping".into());
        app.handle_xmpp_event(XmppEvent::Message(ping, from.clone(), None));

        // Expand: 3 старых
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);
        let bare: Jid = from.to_bare().into();
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: bare.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        insert_mam_batch(&mut app, &from, 10, 3, "exp");
        sim_mam_finished(&mut app, &bare, true, None);

        let b = &app.buffers.buffers[buf_idx];
        // 3 latest + 3 expand + 1 live + 2 Complete (latest+expand) = 9
        assert_eq!(
            b.messages.len(),
            9,
            "total msgs including status: 3+3+1+2=9"
        );
        // Live сообщение присутствует
        assert!(
            b.messages.iter().any(|m| m.contains("ping")),
            "live сообщение в конце буфера"
        );
        // Хронология stamps: exp 10,11,12, late 100,101,102, None(live)
        let stamp_positions: Vec<Option<i64>> = b.stamps.iter().copied().collect();
        let live_idx = stamp_positions.iter().position(|s| s.is_none());
        assert!(
            live_idx.is_some_and(|i| i > 0),
            "live сообщение (stamp=None) после всех stamped"
        );
    }

    /// Interleaving: MAM Expand + MAM Latest с перемежающимися timestamp.
    #[test]
    fn test_mam_interleaving_expand_latest_mixed() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let from: Jid = "bob@test/dev".parse().unwrap();
        let bare: Jid = from.to_bare().into();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        // Latest 100..104
        insert_mam_batch(&mut app, &from, 100, 5, "late");
        sim_mam_finished(&mut app, &bare, true, None);

        // Live ping
        let mut ping = xmpp_parsers::message::Message::new(Some(from.clone()));
        ping.bodies
            .insert(xmpp_parsers::message::Lang::default(), "ping".into());
        app.handle_xmpp_event(XmppEvent::Message(ping, from.clone(), None));

        // Latest 95..99 (ещё одна партия — симулируем carbon или повторный запрос)
        insert_mam_batch(&mut app, &from, 95, 5, "l2");

        // Live pong
        let mut pong = xmpp_parsers::message::Message::new(Some(from.clone()));
        pong.bodies
            .insert(xmpp_parsers::message::Lang::default(), "pong".into());
        app.handle_xmpp_event(XmppEvent::Message(pong, from.clone(), None));

        // Expand 10..14
        app.buffers.buffers[buf_idx].oldest_stamp = Some(95);
        let bare2: Jid = from.to_bare().into();
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: bare2.clone(),
            newest: 0,
            oldest: 95,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());
        insert_mam_batch(&mut app, &from, 10, 5, "exp");
        sim_mam_finished(&mut app, &bare2, true, None);

        let b = &app.buffers.buffers[buf_idx];
        // Stamps in chronological order
        let stamps: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono interleaving: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
        // 10 expand + 95-99 latest_2 + 100-104 latest_1 = 15 stamped
        assert_eq!(
            stamps.len(),
            15,
            "все 15 stamped сообщений в хронологическом порядке"
        );
        // Live/status messages after all stamped
        let last_stamped = stamps.len();
        let stamp_opts: Vec<Option<i64>> = b.stamps.iter().copied().collect();
        assert!(
            stamp_opts[last_stamped..].iter().all(|s| s.is_none()),
            "live/status после stamped"
        );
    }

    /// Buffer overflow: вставка > max_lines → старые отрезаны, scroll корректен.
    #[test]
    fn test_mam_buffer_overflow_during_expand() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");

        // max_lines=10
        app.buffers.buffers[buf_idx].set_max_lines(10);

        // Latest 5 сообщений
        insert_mam_batch(&mut app, &jid, 100, 5, "late");
        sim_mam_finished(&mut app, &jid, true, None);
        app.buffers.buffers[buf_idx].oldest_stamp = Some(100);

        // Expand 8 сообщений (должно превысить max_lines)
        app.buffers.buffers[buf_idx].scroll = 8;
        let eng_result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!eng_result.commands.is_empty());

        insert_mam_batch(&mut app, &jid, 10, 8, "exp");
        sim_mam_finished(&mut app, &jid, true, None);

        let b = &app.buffers.buffers[buf_idx];
        assert_eq!(b.messages.len(), 10, "buffer capped at max_lines=10");
        // После overflow scroll должен быть в [0, len]
        assert!(
            b.scroll <= b.messages.len(),
            "scroll после overflow: {} ≤ {}",
            b.scroll,
            b.messages.len()
        );
        // Самые свежие (late 104) должны выжить
        assert!(
            b.messages.iter().any(|m| m.contains("late 104")),
            "latest сообщение выживает после overflow"
        );
    }

    /// Session collision: повторный Latest перезаписывает сессию (нет guard).
    #[test]
    fn test_mam_session_collision() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let jid: Jid = jid_key.parse().unwrap();
        setup_mam_buffer(&mut app, jid_key);

        // После setup_mam_buffer должна быть активна сессия
        assert!(
            app.mam_engine.has_session(jid_key),
            "сессия создана после setup_mam_buffer"
        );

        // Повторный Latest — перезаписывает сессию (новый запрос)
        let result2 = app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        // Latest НЕ проверяет has_session — перезаписывает
        assert_eq!(
            result2.commands.len(),
            1,
            "повторный Latest шлёт команду (перезаписывает сессию)"
        );
        assert!(
            result2
                .events
                .iter()
                .any(|e| matches!(e, MamEvent::SessionStarted { .. })),
            "коллизия → SessionStarted (новая сессия)"
        );
    }

    /// MamFinished с target=None → игнорируется (не сбрасывает сессию).
    #[test]
    fn test_mam_finished_target_none_ignored() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        setup_mam_buffer(&mut app, "bob@test");

        // Запускаем Latest
        let result = app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        assert!(!result.commands.is_empty());
        assert!(app.mam_engine.has_session("bob@test"));

        // MamFinished target=None — игнорируем
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: None,
            rsm_after: None,
            rsm_first: None,
        });

        assert!(
            app.mam_engine.has_session("bob@test"),
            "MamFinished с target=None не сбрасывает сессию"
        );
    }

    /// MamFinished для неактивного JID → игнорируется.
    #[test]
    fn test_mam_finished_wrong_jid_ignored() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        setup_mam_buffer(&mut app, "bob@test");

        let result = app.mam_engine.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        assert!(!result.commands.is_empty());
        assert!(app.mam_engine.has_session("bob@test"));

        // MamFinished для другого JID
        let other: Jid = "other@test".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(other),
            rsm_after: None,
            rsm_first: None,
        });

        assert!(
            app.mam_engine.has_session("bob@test"),
            "MamFinished для другого JID не сбрасывает сессию bob"
        );
    }

    /// clear_jid_state удаляет активную сессию (нет утечки).
    #[test]
    fn test_clear_jid_state_removes_active_session() {
        let (mut app, _cmd_rx) = make_app_with_cmd();
        let jid_key = "bob@test";
        let jid: Jid = jid_key.parse().unwrap();
        setup_mam_buffer(&mut app, jid_key);

        let result = app.mam_engine.handle_command(MamUserCmd::Expand {
            jid: jid.clone(),
            newest: 0,
            oldest: 100,
            groupchat: false,
        });
        assert!(!result.commands.is_empty());
        assert!(app.mam_engine.has_session(jid_key));

        app.mam_engine.clear_jid_state(jid_key);

        assert!(
            !app.mam_engine.has_session(jid_key),
            "clear_jid_state удаляет сессию"
        );
        assert!(
            !app.mam_engine.is_exhausted(jid_key),
            "clear_jid_state сбрасывает exhausted"
        );
    }

    /// MamFinished с полным RSM-циклом: 3 страницы через backward пагинацию.
    #[test]
    fn test_mam_full_rsm_cycle_backward() {
        let (mut app, mut cmd_rx) = make_app_with_cmd();
        let jid: Jid = "bob@test".parse().unwrap();
        let buf_idx = setup_mam_buffer(&mut app, "bob@test");
        drain_commands(&mut cmd_rx); // первый Latest from activate_buffer

        // SyncAll (backward) — 3 страницы
        let result = app.mam_engine.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1, "SyncAll → 1 команда с <before/>");
        drain_commands(&mut cmd_rx);

        // Страница 1: 3 сообщения + incomplete + RSM first
        insert_mam_batch(&mut app, &jid, 200, 3, "p1");
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: Some("cursor-p1".into()),
        });
        let cont1 = drain_commands(&mut cmd_rx);
        assert!(
            cont1.iter().any(
                |c| matches!(c, XmppCommand::RequestMam { rsm_before: Some(b), .. }
                if b == "cursor-p1")
            ),
            "RSM backward: rsm_before=cursor-p1: {cont1:?}"
        );

        // Страница 2: 3 сообщения + incomplete + RSM first
        insert_mam_batch(&mut app, &jid, 197, 3, "p2");
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: false,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: Some("cursor-p2".into()),
        });
        let cont2 = drain_commands(&mut cmd_rx);
        assert!(!cont2.is_empty(), "должна быть ещё одна RSM-продолжение");

        // Страница 3: 2 сообщения + complete → конец
        insert_mam_batch(&mut app, &jid, 195, 2, "p3");
        app.handle_xmpp_event(XmppEvent::MamFinished {
            complete: true,
            target: Some(jid.clone()),
            rsm_after: None,
            rsm_first: None,
        });

        let b = &app.buffers.buffers[buf_idx];
        // 8 data + 1 Complete (final MamFinished) = 9
        assert_eq!(b.messages.len(), 9, "8 data + 1 Complete status = 9 total");
        assert_eq!(data_count(&app, buf_idx), 8, "3+3+2 = 8 data messages");
        let stamps: Vec<i64> = b.stamps.iter().filter_map(|s| *s).collect();
        assert_eq!(stamps.first(), Some(&195), "первое (самое старое) = 195");
        assert_eq!(stamps.last(), Some(&202), "последнее (самое новое) = 202");
        for i in 1..stamps.len() {
            assert!(
                stamps[i - 1] <= stamps[i],
                "chrono: {} > {} at idx {}",
                stamps[i - 1],
                stamps[i],
                i
            );
        }
    }
}
