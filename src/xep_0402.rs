//! PEP Bookmarks (XEP-0402) — управление закладками на MUC-комнаты.
//!
//! Позволяет:
//! - Получить букмарки с сервера (IQ get на PEP-узел `urn:xmpp:bookmarks:1`)
//! - Опубликовать/убрать букмарк (IQ set)
//! - Получать уведомления об изменении букмарков с других ресурсов (PEP event)
//! - Автоматически входить в комнаты с `autojoin = true` при подключении
//!
//! Использует `xmpp_parsers::bookmarks2::Conference` для парсинга и
//! сериализации конференц-букмарков, и `xmpp_parsers::pubsub` для
//! PEP-запросов.

use std::collections::HashMap;

use minidom::Element;
use xmpp_parsers::{
    bookmarks2::Conference,
    iq::Iq,
    jid::BareJid,
    ns,
    pubsub::{self, pubsub as pubsub_elem},
};

use crate::xmpp::XmppCommand;

// ---------------------------------------------------------------------------
// Типы
// ---------------------------------------------------------------------------

/// Букмарк на MUC-комнату.
#[derive(Debug, Clone)]
pub struct Bookmark {
    /// JID комнаты (bare).
    pub room: BareJid,
    /// Человеческое название (из `name` атрибута).
    pub name: Option<String>,
    /// Ник для входа.
    pub nick: Option<String>,
    /// Пароль для входа.
    pub password: Option<String>,
    /// Автоматически входить при подключении.
    pub autojoin: bool,
}

impl Bookmark {
    /// Создать букмарк из парсенной Conference.
    pub fn from_conference(room: BareJid, conf: Conference) -> Self {
        Self {
            room,
            name: conf.name,
            nick: conf.nick.map(|r| r.to_string()),
            password: conf.password,
            autojoin: conf.autojoin,
        }
    }

    /// Собрать XML-элемент `<conference/>` для публикации.
    pub fn to_conference_element(&self) -> Element {
        // Формируем XML строкой: надёжнее, чем builder API с NcName.
        let auto = if self.autojoin { "true" } else { "false" };
        let mut xml = format!(
            r#"<conference xmlns='{}' autojoin='{}'"#,
            ns::BOOKMARKS2,
            auto,
        );
        if let Some(ref name) = self.name {
            xml.push_str(&format!(r#" name='{}'"#, escape_xml(name)));
        }
        xml.push('>');
        if let Some(ref nick) = self.nick {
            xml.push_str(&format!(r#"<nick>{}</nick>"#, escape_xml(nick)));
        }
        if let Some(ref password) = self.password {
            xml.push_str(&format!(r#"<password>{}</password>"#, escape_xml(password)));
        }
        xml.push_str("</conference>");
        xml.parse().expect("valid conference XML")
    }
}

/// Экранировать XML-спецсимволы для атрибутов и текста.
fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&apos;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// Построение IQ (через строки XML — как MAM в xmpp.rs)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// BookmarkEngine — стейт-машина
// ---------------------------------------------------------------------------

/// Движок букмарков. Хранит текущее состояние (кэш загруженных с сервера
/// букмарков) и генерирует XMPP-команды для запроса/публикации.
#[derive(Debug)]
pub struct BookmarkEngine {
    /// Кэш букмарков: room JID → Bookmark.
    bookmarks: HashMap<BareJid, Bookmark>,
    /// Флаг: букмарки уже загружены с сервера.
    loaded: bool,
    /// IQ ID последнего запроса (чтобы сопоставить ответ).
    pending_iq_id: Option<String>,
}

impl BookmarkEngine {
    pub fn new() -> Self {
        Self {
            bookmarks: HashMap::new(),
            loaded: false,
            pending_iq_id: None,
        }
    }

    /// Был ли уже загружен список букмарков.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Вернуть все букмарки.
    pub fn all(&self) -> Vec<&Bookmark> {
        let mut v: Vec<_> = self.bookmarks.values().collect();
        v.sort_by_key(|a| a.room.to_string());
        v
    }

    /// Найти букмарк по JID комнаты.
    pub fn get(&self, room: &BareJid) -> Option<&Bookmark> {
        self.bookmarks.get(room)
    }

    /// Ник, с которым надо входить в комнату `room` (адрес из `/join`,
    /// control socket, hotlist — откуда угодно).
    ///
    /// `None` — закладки нет, ник в ней пуст или адрес не разбирается:
    /// спрашивающий уходит на следующий уровень разрешения ника. Пустой ник
    /// наружу не отдаём намеренно: `{room}/` в JID не разбирается, и вход
    /// «ник из ничего» был бы отказом сервера без объяснения причины.
    pub fn nick_for(&self, room: &str) -> Option<&str> {
        let bare = BareJid::new(room.trim()).ok()?;
        self.bookmarks
            .get(&bare)?
            .nick
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
    }

    /// Вернуть комнаты с autojoin = true.
    pub fn autojoin_rooms(&self) -> Vec<BareJid> {
        self.bookmarks
            .values()
            .filter(|b| b.autojoin)
            .map(|b| b.room.clone())
            .collect()
    }

    /// Обработать входящий PEP-уведомление / ответ на запрос.
    /// Возвращает список команд, которые надо отправить (например, JoinRoom
    /// для новых autojoin).
    pub fn handle_items(&mut self, items: Vec<pubsub_elem::Item>) -> Vec<XmppCommand> {
        let mut cmds = Vec::new();
        for item in items {
            let Some(payload) = &item.payload else {
                continue;
            };
            let room_jid = match item
                .id
                .as_ref()
                .map(|id| id.0.as_str())
                .and_then(|s| BareJid::new(s).ok())
            {
                Some(j) => j,
                None => continue,
            };

            // Пытаемся распарсить как Conference
            if let Ok(conf) = Conference::try_from(payload.clone()) {
                let bookmark = Bookmark::from_conference(room_jid.clone(), conf);
                let was_autojoin = self
                    .bookmarks
                    .get(&room_jid)
                    .map(|b| b.autojoin)
                    .unwrap_or(false);
                let is_new = !self.bookmarks.contains_key(&room_jid);

                self.bookmarks.insert(room_jid.clone(), bookmark);

                // Если autojoin включён и комната новая или autojoin только что
                // включили — генерируем JoinRoom.
                if is_new || (!was_autojoin) {
                    if let Some(bm) = self.bookmarks.get(&room_jid) {
                        if bm.autojoin {
                            cmds.push(XmppCommand::JoinRoom {
                                room: room_jid.to_string(),
                                nick: bm.nick.clone(),
                            });
                        }
                    }
                }
            }
        }
        self.loaded = true;
        cmds
    }

    /// Обработать retract (удаление букмарка).
    pub fn handle_retract(&mut self, ids: Vec<pubsub::ItemId>) {
        for id in ids {
            if let Ok(room) = BareJid::new(&id.0) {
                self.bookmarks.remove(&room);
            }
        }
    }

    /// Сбросить состояние (при переподключении).
    pub fn reset(&mut self) {
        self.bookmarks.clear();
        self.loaded = false;
        self.pending_iq_id = None;
    }

    /// Запомнить ник, которым сервер нас в комнате утвердил (XEP-0045 §7.6 —
    /// ник меняем мы, а утверждает его сервер).
    ///
    /// Возвращает обновлённый букмарк, когда его надо опубликовать, и `None`,
    /// когда причины для публикации нет: в закладке уже этот же ник (иначе
    /// эхо собственной публикации вернуло бы тот же ник и второй IQ гонял бы
    /// по кругу) либо закладки на комнату нет вовсе. Новой закладки отсюда не
    /// заводится — список комнат принадлежит человеку, и дописывать в него
    /// строку без спроса мы не вправе; `None` для комнаты без закладки значит
    /// «не трогать», а не «ошибка».
    ///
    /// Публикация заменяет `<conference/>` целиком, поэтому ник уносит на
    /// сервер вместе с `name`, `password` и `autojoin` — их менять нельзя.
    pub fn set_nick(&mut self, room: &BareJid, nick: &str) -> Option<Bookmark> {
        let bookmark = self.bookmarks.get_mut(room)?;
        if bookmark.nick.as_deref() == Some(nick) {
            return None;
        }
        bookmark.nick = Some(nick.to_string());
        Some(bookmark.clone())
    }

    /// IQ get: запросить букмарки с сервера. `to` — собственный булый адрес:
    /// PEP-узел живёт на адресе владельца (XEP-0163 §5.2), а запрос без `to`
    /// сервер читает как обращение к собственному pubsub-узлу и честно
    /// отвечает `item-not-found` — кэш закладок оставался пустым, и ник из
    /// закладки при `/join` не применялся.
    pub fn build_request_iq(&mut self, to: &str) -> Option<XmppCommand> {
        let id = format!("bookmarks-get-{}", fastrand());
        self.pending_iq_id = Some(id.clone());
        build_request_iq_inner(&id, to)
    }

    /// IQ set: опубликовать букмарк (`to` — владелец PEP-узла).
    pub fn build_publish_iq(&self, to: &str, bm: &Bookmark) -> Option<XmppCommand> {
        let id = format!("bookmarks-pub-{}", fastrand());
        build_publish_iq_inner(&id, to, bm)
    }

    /// IQ set: удалить букмарк (`to` — владелец PEP-узла).
    pub fn build_retract_iq(&self, to: &str, room: &BareJid) -> Option<XmppCommand> {
        let id = format!("bookmarks-ret-{}", fastrand());
        build_retract_iq_inner(&id, to, room)
    }

    /// Сопоставить IQ ID с ожидаемым запросом.
    pub fn is_pending(&self, iq_id: &str) -> bool {
        self.pending_iq_id.as_deref() == Some(iq_id)
    }
}

// ---------------------------------------------------------------------------
// Построение IQ (вспомогательные функции)
// ---------------------------------------------------------------------------

/// IQ get: запросить букмарки (без engine). `to` — владелец PEP-узла.
fn build_request_iq_inner(id: &str, to: &str) -> Option<XmppCommand> {
    let xml = format!(
        r#"<iq xmlns='jabber:client' type='get' id='{id}' to='{to}'>
  <pubsub xmlns='http://jabber.org/protocol/pubsub'>
    <items node='urn:xmpp:bookmarks:1'/>
  </pubsub>
</iq>"#,
    );
    let elem: Element = xml.parse().ok()?;
    let iq = Iq::try_from(elem).ok()?;
    Some(XmppCommand::SendStanza(iq.into()))
}

/// IQ set: опубликовать букмарк.
fn build_publish_iq_inner(id: &str, to: &str, bookmark: &Bookmark) -> Option<XmppCommand> {
    let conf = bookmark.to_conference_element();
    let xml = format!(
        r#"<iq xmlns='jabber:client' type='set' id='{id}' to='{to}'>
  <pubsub xmlns='http://jabber.org/protocol/pubsub'>
    <publish node='urn:xmpp:bookmarks:1'>
      <item id='{room}'/>
    </publish>
  </pubsub>
</iq>"#,
        room = bookmark.room,
    );
    let mut elem: Element = xml.parse().ok()?;
    // Добавляем payload к <item/>
    if let Some(pubsub) = elem.children_mut().find(|c| c.is("pubsub", ns::PUBSUB)) {
        if let Some(publish) = pubsub.children_mut().find(|c| c.is("publish", ns::PUBSUB)) {
            if let Some(item) = publish.children_mut().find(|c| c.is("item", ns::PUBSUB)) {
                item.append_child(conf);
            }
        }
    }
    let iq = Iq::try_from(elem).ok()?;
    Some(XmppCommand::SendStanza(iq.into()))
}

/// IQ set: удалить букмарк.
fn build_retract_iq_inner(id: &str, to: &str, room: &BareJid) -> Option<XmppCommand> {
    let xml = format!(
        r#"<iq xmlns='jabber:client' type='set' id='{id}' to='{to}'>
  <pubsub xmlns='http://jabber.org/protocol/pubsub'>
    <retract node='urn:xmpp:bookmarks:1'>
      <item id='{room}'/>
    </retract>
  </pubsub>
</iq>"#,
    );
    let elem: Element = xml.parse().ok()?;
    let iq = Iq::try_from(elem).ok()?;
    Some(XmppCommand::SendStanza(iq.into()))
}

/// Простой счётчик для ID запросов.
fn fastrand() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// Попытаться извлечь список букмарков из PEP-уведомления (pubsub#event).
///
/// Возвращает `(items, retracted_ids)`, если элемент является событием
/// на узле `urn:xmpp:bookmarks:1`.
pub fn extract_bookmarks_event(
    elem: &Element,
) -> Option<(Vec<pubsub_elem::Item>, Vec<pubsub::ItemId>)> {
    // <event xmlns='http://jabber.org/protocol/pubsub#event'>
    //   <items node='urn:xmpp:bookmarks:1'>
    //     <item id='room@conf'><conference .../></item>
    //   </items>
    // </event>
    let event = pubsub::Event::try_from(elem.clone()).ok()?;
    match event.payload {
        pubsub::event::Payload::Items {
            node,
            published,
            retracted,
        } => {
            if node.0 != ns::BOOKMARKS2 {
                return None;
            }
            // Конвертируем event::Item → pubsub::Item (одинаковые поля)
            let items = published
                .into_iter()
                .map(|eitem| pubsub_elem::Item {
                    id: eitem.id,
                    publisher: eitem.publisher,
                    payload: eitem.payload,
                })
                .collect();
            Some((items, retracted))
        }
        _ => None,
    }
}

/// Попытаться извлечь букмарки из IQ-ответа (pubsub items).
pub fn extract_bookmarks_items(elem: &Element) -> Option<Vec<pubsub_elem::Item>> {
    // <pubsub xmlns='http://jabber.org/protocol/pubsub'>
    //   <items node='urn:xmpp:bookmarks:1'>
    //     <item id='room@conf'><conference .../></item>
    //   </items>
    // </pubsub>
    let pubsub = pubsub::PubSub::try_from(elem.clone()).ok()?;
    match pubsub {
        pubsub::PubSub::Items(items) => Some(items.items),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use xmpp_parsers::pubsub::pubsub::Item;

    #[test]
    fn test_bookmark_to_from_conference() {
        let elem: Element =
            r#"<conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='Test Room'>
            <nick>mynick</nick>
            <password>secret</password>
        </conference>"#
                .parse()
                .unwrap();

        let conf = Conference::try_from(elem).unwrap();
        let room: BareJid = "room@conference.test".parse().unwrap();
        let bm = Bookmark::from_conference(room.clone(), conf);

        assert_eq!(bm.room, room);
        assert_eq!(bm.name.as_deref(), Some("Test Room"));
        assert_eq!(bm.nick.as_deref(), Some("mynick"));
        assert_eq!(bm.password.as_deref(), Some("secret"));
        assert!(bm.autojoin);

        // Round-trip через Element
        let elem2 = bm.to_conference_element();
        let conf2 = Conference::try_from(elem2).unwrap();
        let bm2 = Bookmark::from_conference(room, conf2);

        assert_eq!(bm2.name, bm.name);
        assert_eq!(bm2.nick, bm.nick);
        assert_eq!(bm2.password, bm.password);
        assert_eq!(bm2.autojoin, bm.autojoin);
    }

    #[test]
    fn test_bookmark_minimal() {
        let elem: Element = r#"<conference xmlns='urn:xmpp:bookmarks:1' autojoin='false'/>"#
            .parse()
            .unwrap();
        let conf = Conference::try_from(elem).unwrap();
        let room: BareJid = "empty@test".parse().unwrap();
        let bm = Bookmark::from_conference(room, conf);

        assert!(!bm.autojoin);
        assert!(bm.name.is_none());
        assert!(bm.nick.is_none());
        assert!(bm.password.is_none());
    }

    #[test]
    fn test_engine_autojoin() {
        let mut engine = BookmarkEngine::new();
        assert!(!engine.is_loaded());

        let item1: Element = r#"<item xmlns='http://jabber.org/protocol/pubsub' id='room1@conf'>
            <conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='Room1'>
                <nick>nick1</nick>
            </conference>
        </item>"#
            .parse()
            .unwrap();
        let item1 = Item::try_from(item1).unwrap();

        let item2: Element = r#"<item xmlns='http://jabber.org/protocol/pubsub' id='room2@conf'>
            <conference xmlns='urn:xmpp:bookmarks:1' autojoin='false' name='Room2'/>
        </item>"#
            .parse()
            .unwrap();
        let item2 = Item::try_from(item2).unwrap();

        let cmds = engine.handle_items(vec![item1, item2]);
        assert!(engine.is_loaded());
        assert_eq!(engine.all().len(), 2);

        // autojoin room1 → должен сгенерировать JoinRoom
        let join_cmds: Vec<_> = cmds
            .iter()
            .filter(|c| matches!(c, XmppCommand::JoinRoom { .. }))
            .collect();
        assert_eq!(join_cmds.len(), 1, "room1 has autojoin=true");
        if let XmppCommand::JoinRoom { room, nick } = &join_cmds[0] {
            assert_eq!(room, "room1@conf");
            assert_eq!(nick.as_deref(), Some("nick1"));
        }

        // autojoin rooms list
        let autojoin = engine.autojoin_rooms();
        assert_eq!(autojoin.len(), 1);
        assert_eq!(autojoin[0].to_string(), "room1@conf");
    }

    #[test]
    fn test_engine_retract() {
        let mut engine = BookmarkEngine::new();
        let item: Element = r#"<item xmlns='http://jabber.org/protocol/pubsub' id='room1@conf'>
            <conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='Room1'/>
        </item>"#
            .parse()
            .unwrap();
        engine.handle_items(vec![Item::try_from(item).unwrap()]);
        assert_eq!(engine.all().len(), 1);

        engine.handle_retract(vec![pubsub::ItemId("room1@conf".into())]);
        assert!(engine.all().is_empty());
    }

    #[test]
    fn test_extract_from_iq_response() {
        let xml = r#"<pubsub xmlns='http://jabber.org/protocol/pubsub'>
            <items node='urn:xmpp:bookmarks:1'>
                <item id='test@conference.test'>
                    <conference xmlns='urn:xmpp:bookmarks:1' autojoin='false' name='Test'/>
                </item>
            </items>
        </pubsub>"#;
        let elem: Element = xml.parse().unwrap();
        let items = extract_bookmarks_items(&elem).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].id.as_ref().map(|id| id.0.as_str()),
            Some("test@conference.test")
        );
    }

    #[test]
    fn test_extract_from_event() {
        let xml = r#"<event xmlns='http://jabber.org/protocol/pubsub#event'>
            <items node='urn:xmpp:bookmarks:1'>
                <item id='muc@conference.test'>
                    <conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='MUC'/>
                </item>
            </items>
        </event>"#;
        let elem: Element = xml.parse().unwrap();
        let (items, retracted) = extract_bookmarks_event(&elem).unwrap();
        assert_eq!(items.len(), 1);
        assert!(retracted.is_empty());
        assert_eq!(
            items[0].id.as_ref().map(|id| id.0.as_str()),
            Some("muc@conference.test")
        );
    }

    #[test]
    fn test_engine_reset() {
        let mut engine = BookmarkEngine::new();
        let item: Element = r#"<item xmlns='http://jabber.org/protocol/pubsub' id='r@c'>
            <conference xmlns='urn:xmpp:bookmarks:1' autojoin='true'/>
        </item>"#
            .parse()
            .unwrap();
        engine.handle_items(vec![Item::try_from(item).unwrap()]);
        assert!(engine.is_loaded());
        assert_eq!(engine.all().len(), 1);

        engine.reset();
        assert!(!engine.is_loaded());
        assert!(engine.all().is_empty());
    }

    #[test]
    fn test_build_request_iq() {
        let mut engine = BookmarkEngine::new();
        let cmd = engine.build_request_iq("me@test");
        let xml = format!("{cmd:?}");
        assert!(xml.contains("me@test"), "PEP-запрос обязан адресоваться владельцу узла: {xml}");
        assert!(engine.is_pending("bookmarks-get-0"));
    }

    /// Движок с одним букмарком `room@conf.test`.
    fn engine_with(conference: &str) -> BookmarkEngine {
        let mut engine = BookmarkEngine::new();
        let item: Element = format!(
            r#"<item xmlns='http://jabber.org/protocol/pubsub' id='room@conf.test'>
                   {conference}
               </item>"#
        )
        .parse()
        .unwrap();
        engine.handle_items(vec![Item::try_from(item).unwrap()]);
        engine
    }

    /// Комната, для которой есть полный букмарк.
    const FULL: &str = r#"<conference xmlns='urn:xmpp:bookmarks:1' autojoin='true' name='Тест'>
                             <nick>sss</nick>
                             <password>s3cret</password>
                         </conference>"#;

    /// Публикация `conference` заменяет узел целиком (XEP-0402), поэтому
    /// сохранение принятого ника обязано унести на сервер и имя, и пароль, и
    /// `autojoin` — иначе `/nick` тихо лишит комнату авто входа.
    #[test]
    fn test_the_accepted_nick_rewrites_the_bookmark_whole() {
        let mut engine = engine_with(FULL);
        let room: BareJid = "room@conf.test".parse().unwrap();

        let updated = engine
            .set_nick(&room, "sss2")
            .expect("ник другой — букмарк просится наружу");
        assert_eq!(updated.nick.as_deref(), Some("sss2"));
        assert_eq!(updated.name.as_deref(), Some("Тест"));
        assert_eq!(updated.password.as_deref(), Some("s3cret"));
        assert!(updated.autojoin, "авто вход не отключается сменой ника");

        // Кэш обновлён сразу: следующий autojoin этой сессии должен идти
        // уже под принятым ником, а не под прежним.
        assert_eq!(
            engine.get(&room).unwrap().nick.as_deref(),
            Some("sss2"),
            "кэш должен разделять новый ник"
        );

        // И на wire всё доезжает целым.
        let conf = Conference::try_from(updated.to_conference_element()).unwrap();
        assert_eq!(conf.name.as_deref(), Some("Тест"));
        assert_eq!(conf.password.as_deref(), Some("s3cret"));
        assert!(conf.autojoin);
        assert_eq!(conf.nick.map(|n| n.to_string()).as_deref(), Some("sss2"));
    }

    /// Сервер подтвердил ровно тот ник, что уже лежит в закладке: второй
    /// публикации быть не может — эхо собственной публикации вернуло бы
    /// тот же 110 и гоняло бы IQ по кругу.
    #[test]
    fn test_the_bookmark_that_already_has_the_nick_stays_quiet() {
        let mut engine = engine_with(FULL);
        let room: BareJid = "room@conf.test".parse().unwrap();

        assert!(
            engine.set_nick(&room, "sss").is_none(),
            "тот же ник — не изменение, а значит и не публикация"
        );
    }

    /// Комнаты без закладки у пользователя нет — заводить её из-за смены ника
    /// значило бы писать в его список комнат без спросу.
    #[test]
    fn test_a_room_without_a_bookmark_is_not_bookmarked_by_us() {
        let mut engine = BookmarkEngine::new();
        let room: BareJid = "room@conf.test".parse().unwrap();

        assert!(
            engine.set_nick(&room, "sss2").is_none(),
            "букмарка нет — выдумывать его нельзя"
        );
        assert!(engine.all().is_empty(), "список комнат не пополнел");
    }

    /// Закладка без `<nick/>` — правило сервера: что выдали, то и запоминаем.
    #[test]
    fn test_a_bookmark_without_a_nick_adopts_the_granted_one() {
        let mut engine = engine_with(
            r#"<conference xmlns='urn:xmpp:bookmarks:1' autojoin='false' name='Тест'/>"#,
        );
        let room: BareJid = "room@conf.test".parse().unwrap();

        let updated = engine
            .set_nick(&room, "boss")
            .expect("ника не было — есть что сохранять");
        assert_eq!(updated.nick.as_deref(), Some("boss"));
        assert!(!updated.autojoin, "autojoin остаётся как было");
    }

    /// Ник закладки отдаётся по комнате и только по своей: `/join` без ника
    /// обязан спросить именно закладку этой комнаты, а не промахнуться в
    /// чужую или выдумать ник из отсутствующей. Пустой (или из пробелов) ник
    /// закладки — то же, что его отсутствие: `{room}/` в JID не разбирается.
    #[test]
    fn test_ник_закладки_отдаётся_по_своей_комнате() {
        let engine = engine_with(FULL);

        assert_eq!(engine.nick_for("room@conf.test"), Some("sss"));
        assert_eq!(
            engine.nick_for("other@conf.test"),
            None,
            "чужая комната не получает чужой ник"
        );
        assert_eq!(engine.nick_for("не jid"), None, "неразбираемый адрес — None");

        let empty = engine_with(
            r#"<conference xmlns='urn:xmpp:bookmarks:1' autojoin='true'>
                   <nick>   </nick>
               </conference>"#,
        );
        assert_eq!(
            empty.nick_for("room@conf.test"),
            None,
            "ник из пробелов — не ник"
        );
    }
}
