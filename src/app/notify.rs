//! Политика OSC 777-тостов: когда клиенту позволено стукать, а когда он обязан
//! молчать.
//!
//! Решение живёт здесь, а его исполнение — в `src/app/event.rs`, куда прибывает
//! `XmppEvent`. Разделены нарочно: `notify_osc777` пишет прямо в терминал между
//! кадрами и из теста не наблюдаема, решение же — чистая функция от состояния
//! приложения.

use crate::config::MucNotify;

use super::App;

/// Адресовано ли сообщение человеку с ником `nick`?
///
/// Обращением считается совпавшее целое слово (регистронезависимо) и договорные
/// адреса рассылки `@all`/`@here` — XEP-0045 их не определяет, но комнаты их
/// используют. Ник внутри чужого слова обращением не считается: `сс` не
/// отзывается на «рассказ», а `sss` — на `my_sss`, иначе человек собирал бы
/// тосты чужой переписки. Собака при этом значима: `all` без неё — английское
/// слово, а не адрес.
pub fn mentions_nick(body: &str, nick: &str) -> bool {
    let nick = nick.trim().to_lowercase();
    if nick.is_empty() {
        return false;
    }
    let body = body.to_lowercase();
    body.split_whitespace().any(|word| {
        // Граница слова — всё, что не может стоять внутри ника; подчёркивание
        // к такой границе не относится, оно часть ника.
        let word = word.trim_matches(|c: char| {
            !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
        });
        word == nick
            || word
                .strip_prefix('@')
                .is_some_and(|broadcast| broadcast == "all" || broadcast == "here")
    })
}

impl App {
    /// Тост на личное сообщение: заголовок — автор, тело — письмо. `None` —
    /// стучать нельзя или нечем. `from_archive` означает строку, выгруженную из
    /// MAM или карбон-архива: её человек заказал сам (`/history`), и тост на
    /// каждую такую строку был бы пушем на собственный запрос.
    pub fn personal_notification(
        &self,
        who: &str,
        body: &str,
        from_archive: bool,
    ) -> Option<(String, String)> {
        if !self.notify || self.focused || from_archive || body.is_empty() {
            return None;
        }
        Some((who.to_string(), body.to_string()))
    }

    /// Тост на реплику комнаты. В режиме `muc = "mentions"` (по умолчанию) —
    /// только на обращение: шум комнаты тостить нельзя, иначе тумблер
    /// «только обращения» превращается в «тостить всё подряд». Ника в карте нет
    /// (вход ещё не подтверждён событием `RoomNick`) — тостим: потерять
    /// обращение молча хуже, чем пережить одиншний тост.
    pub fn room_notification(&self, room: &str, body: &str) -> Option<(String, String)> {
        if !self.notify || self.focused || body.is_empty() {
            return None;
        }
        let addressed = self.ui.notifications.muc == MucNotify::All
            || match self.room_nicks.get(room) {
                Some(nick) => mentions_nick(body, nick),
                None => true,
            };
        addressed.then(|| (format!("[{room}]"), body.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::mentions_nick;
    use crate::config::MucNotify;
    use crate::test_harness::*;

    const ROOM: &str = "room@conf.example.org";

    /// Ник — целое слово или он мелькнул внутри чужого? Разница в границе
    /// слова, а не в наличии букв.
    #[test]
    fn test_a_mention_is_a_whole_word_whatever_the_case() {
        assert!(mentions_nick("SSS, посмотри", "sss"), "регистр не вправе решать");
        assert!(mentions_nick("привет (sss)!", "sss"), "скобки и восклицательный не сбивают адрес");
        assert!(!mentions_nick("рассказ", "сс"), "ник внутри чужого слова — не обращение");
    }

    /// Подчёркивание — часть ника, а не разделитель: иначе `sss` откликалось бы
    /// на `my_sss`, и человек получал бы тосты чужой переписки.
    #[test]
    fn test_an_underscore_belongs_to_the_nick() {
        assert!(mentions_nick("my_sss: глянь", "my_sss"), "ник с подчёркиванием узнаётся целиком");
        assert!(!mentions_nick("my_sss: глянь", "sss"), "хвост чужого ника — не обращение");
    }

    /// `@all` и `@here` — договорные адреса рассылки в MUC: они адресованы всем
    /// и должны отзываться независимо от ника.
    #[test]
    fn test_the_broadcast_addresses_address_everyone() {
        assert!(mentions_nick("@all, совещание", "boss"), "@all адресует всем");
        assert!(mentions_nick("@HERE", "boss"), "регистр адреса рассылки тот же");
        assert!(!mentions_nick("@everyone, совещание", "boss"), "чужой адрес — не наш");
        assert!(
            !mentions_nick("@allowed to speak", "boss"),
            "`@all` внутри другого слова обращением быть не может"
        );
    }

    /// `all`/`here` без собаки — обычные английские слова: с ними режим
    /// «только обращения» звенел бы на «that's all» и молчал бы на рассылку.
    #[test]
    fn test_a_bare_all_is_not_a_broadcast() {
        assert!(!mentions_nick("that's all folks", "boss"), "английское all — не адрес");
    }

    #[test]
    fn test_an_empty_input_matches_nothing() {
        assert!(!mentions_nick("", "sss"), "пустое тело никого не адресует");
        assert!(!mentions_nick("sss, привет", ""), "без ника узнавать обращение не по чему");
    }

    /// Терминал в фокусе — человек смотрит на ленту: тост поверх читаемого это
    /// не уведомление, а помеха.
    #[test]
    fn test_a_focused_terminal_never_tosts() {
        let app = make_app();
        assert!(app.focused, "свежий клиент считает себя в фокусе");
        assert!(app.personal_notification("alice", "привет", false).is_none());

        let app = make_app();
        assert!(app.room_notification(ROOM, "@all, совещание").is_none());
    }

    /// Выключатель глушит всё: и личные, и комнаты, и обращения — иначе
    /// «отключил нотификации» означало бы «отключил половину».
    #[test]
    fn test_the_switch_silences_both_chats_and_rooms() {
        let mut app = make_app();
        app.focused = false;
        app.notify = false;
        app.room_nicks.insert(ROOM.into(), "sss".into());

        assert!(app.personal_notification("alice", "привет", false).is_none());
        assert!(app.room_notification(ROOM, "sss, ты?").is_none());
    }

    #[test]
    fn test_an_empty_body_never_tosts() {
        let mut app = make_app();
        app.focused = false;
        assert!(app.personal_notification("alice", "", false).is_none());
        assert!(app.room_notification(ROOM, "").is_none());
    }

    /// Строка из архива — не пришедшее сообщение: человек заказал её сам
    /// (`/history`), и тост на каждую выгруженную строку был бы пушем на
    /// собственный запрос.
    #[test]
    fn test_an_archive_line_never_tosts() {
        let mut app = make_app();
        app.focused = false;
        assert!(
            app.personal_notification("alice", "из архива", true).is_none(),
            "выгрузка из MAM тостить не вправе"
        );
    }

    /// Личное письмо в неактивный терминал — единственный случай, где тост
    /// обязан быть. Заголовок — автор, тело — письмо.
    #[test]
    fn test_a_live_personal_message_tosts_with_its_author() {
        let mut app = make_app();
        app.focused = false;
        assert_eq!(
            app.personal_notification("alice", "привет", false),
            Some(("alice".into(), "привет".into())),
            "тост обязан называть автора и нести тело"
        );
    }

    /// Комната в режиме `mentions`: реплика «вообще всем» тоста не заслуживает,
    /// названный ник — заслуживает.
    #[test]
    fn test_a_room_tosts_only_on_an_address() {
        let mut app = make_app();
        app.focused = false;
        app.room_nicks.insert(ROOM.into(), "sss".into());

        assert!(app.room_notification(ROOM, "всем привет").is_none(), "шум комнаты — не обращение");
        assert!(app.room_notification(ROOM, "sss, глянь диф").is_some(), "названный ник обязан отозваться");
        assert!(app.room_notification(ROOM, "@all, совещание").is_some(), "рассылка — обращение");
    }

    /// `muc = "all"` — прежнее поведение, на каждую реплику.
    #[test]
    fn test_the_all_mode_tosts_on_every_room_message() {
        let mut app = make_app();
        app.focused = false;
        app.ui.notifications.muc = MucNotify::All;
        app.room_nicks.insert(ROOM.into(), "sss".into());
        assert!(app.room_notification(ROOM, "просто разговор").is_some());
    }

    /// Ника нет: комната расписана закладкой без ника, или событие о входе ещё
    /// не дошло. Молчать здесь — значит потерять обращение молча, а лишний
    /// тост человек переживёт.
    #[test]
    fn test_a_room_whose_nick_is_unknown_tosts() {
        let mut app = make_app();
        app.focused = false;
        assert!(
            app.room_notification(ROOM, "что-то говорят").is_some(),
            "неизвестный ник не вправе глушить комнату"
        );
    }

    /// Ник приезжает событием от воркера и снимается тем же событием с пустым
    /// ником: карта обязана отражать то, где мы стоим сейчас, а не память о
    /// былых входах.
    #[test]
    fn test_the_room_nick_arrives_and_leaves_as_an_event() {
        use crate::xmpp::XmppEvent;
        let mut app = make_app();

        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: ROOM.into(),
            nick: "sss".into(),
        });
        assert_eq!(
            app.room_nicks.get(ROOM).map(String::as_str),
            Some("sss"),
            "воркер сообщил ник — приложение обязано его запомнить"
        );

        app.handle_xmpp_event(XmppEvent::RoomNick {
            room: ROOM.into(),
            nick: String::new(),
        });
        assert!(
            !app.room_nicks.contains_key(ROOM),
            "после выхода ник обязан исчезнуть из карты"
        );

        app.focused = false;
        assert!(
            app.room_notification(ROOM, "о чём-то говорят").is_some(),
            "комната без ника возвращается в безопасный режим — тостить"
        );
    }
}
