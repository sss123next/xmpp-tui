//! XEP-0065: SOCKS5 Bytestreams (1.8.2, Stable).
//!
//! Передача файлов через серверный SOCKS5-компонент (`mod_proxy65` в
//! Prosody, `mod_s5b_proxy` в ejabberd) — маршрутизируемый резерв HTTP
//! Upload и IBB. Здесь чистая часть: DST.ADDR (§6.7), кадры SOCKS5,
//! XML-станзы, disco-разбор и политика приёма. Сокеты и фоновые задачи —
//! в `xmpp`.
//!
//! Порядок (заявитель): offer IQ-set пиру со streamhost'ами → ждём result
//! (пир УЖЕ сидит в сокете прокси — ответ запаздывает до его CONNECT) →
//! свой CONNECT с тем же DST.ADDR → `<activate/>` IQ-set прокси ПО СОКЕТУ
//! (не по XMPP!) → только после IQ-result в сокете льём файл.
//!
//! XEP-0260 — Jingle-транспорт этого же протокола; без Jingle-стеки он нам
//! не нужен, здесь именно 0065.

use minidom::Element;

pub const NS_BYTESTREAMS: &str = "http://jabber.org/protocol/bytestreams";

/// Disco-идентичность прокси (§3): category='proxy', type='bytestreams'.
pub const PROXY_CATEGORY: &str = "proxy";
pub const PROXY_TYPE: &str = "bytestreams";

/// Сколько кандидатов с домена раскручивать disco#info (component-сервисы
/// отдают items без feature-атрибутов — фильтровать по ним нечем).
pub const MAX_PROXY_CANDIDATES: usize = 10;

/// offer без `mode`: TCP — значение по умолчанию (slixmpp аттрибут не шлёт).
pub fn build_offer_xml(sid: &str, streamhosts: &[(String, String, u16)]) -> String {
    let mut hosts = String::new();
    for (jid, host, port) in streamhosts {
        hosts.push_str(&format!(
            "<streamhost jid='{jid}' host='{host}' port='{port}'/>"
        ));
    }
    format!("<query xmlns='{NS_BYTESTREAMS}' sid='{sid}'>{hosts}</query>")
}

pub fn build_offer_iq(id: &str, to: &str, sid: &str, streamhosts: &[(String, String, u16)]) -> String {
    format!(
        "<iq type='set' xmlns='jabber:client' id='{id}' to='{to}'>{}</iq>",
        build_offer_xml(sid, streamhosts)
    )
}

/// Ответ Target'а на offer: тот же sid + streamhost-used (§6.7.3) и строго
/// с `to`: клиентский result без адреса Prosody никуда не доставляет — он
/// ищет под него исходящий запрос, не находит и молча роняет станцию
/// (П.33: ответ пиру именно так и потерялся). NS на корне явный: станца
/// собирается строкой и разбирается `Iq::try_from`, а тот `jabber:client`
/// требует видимым.
pub fn build_offer_result_xml(id: &str, sid: &str, used_jid: &str, to: &str) -> String {
    format!(
        "<iq type='result' xmlns='jabber:client' id='{id}' to='{to}'><query xmlns='{NS_BYTESTREAMS}' \
         sid='{sid}'><streamhost-used jid='{used_jid}'/></query></iq>"
    )
}

/// `activate` уходит по XMPP-потоку на jid прокси, а НЕ по SOCKS-сокету:
/// формулировка XEP §6.7.5 про сокет никем не реализована (Prosody 13 после
/// CONNECT приостанавливает сокет и не читает с него ничего; slixmpp шлёт
/// activate через `iq.send()`). Явный `jabber:client` держим: станца
/// собирается строкой и разбирается `Iq::try_from`, а тому NS виден.
/// from допишет сервер на входе c2s — в станзе его нет намеренно, и именно
/// серверную пометку прокси использует в хеше DST.ADDR (full JID заявителя).
pub fn build_activate_iq(id: &str, proxy_jid: &str, sid: &str, target_jid: &str) -> String {
    format!(
        "<iq type='set' xmlns='jabber:client' id='{id}' to='{proxy_jid}'><query \
         xmlns='{NS_BYTESTREAMS}' sid='{sid}'><activate>{target_jid}</activate></query></iq>"
    )
}

/// IQ-get `<query xmlns=bytestreams/>` — запрос сетевого адреса прокси
/// (host:port приходят только отсюда, не из disco; slixmpp
/// `get_network_address`).
pub fn build_proxy_addr_iq(id: &str, to: &str) -> String {
    format!(
        "<iq type='get' xmlns='jabber:client' id='{id}' to='{to}'><query xmlns='{NS_BYTESTREAMS}'/></iq>"
    )
}

/// DST.ADDR = SHA1hex(SID + Requester JID + Target JID), §6.7. JID'ы —
/// строкой как их видит сервер (с ресурсом): обе стороны считают от одного
/// и того же ракурса, нормализацию сделал сервер на приёме.
pub fn dest_hash(sid: &str, requester: &str, target: &str) -> String {
    let mut context = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    context.update(sid.as_bytes());
    context.update(requester.as_bytes());
    context.update(target.as_bytes());
    hex_lower(context.finish().as_ref())
}

/// Приветствие SOCKS5: версия 5, один метод — без аутентификации (§6.7.1).
pub const SOCKS_GREETING: [u8; 3] = [0x05, 0x01, 0x00];

/// CONNECT: FQDN = 40 ASCII hex-символов хеша (НЕ 20 сырых байт), порт 0
/// (§6.7.2). Ответ прокси обязан вернуть те же DST.ADDR/DST.PORT.
pub fn socks_connect_frame(dest_hex: &str) -> Vec<u8> {
    let mut frame = vec![0x05, 0x01, 0x00, 0x03, dest_hex.len() as u8];
    frame.extend_from_slice(dest_hex.as_bytes());
    frame.extend_from_slice(&[0x00, 0x00]);
    frame
}

/// Разбор ответа на приветствие: ждём 2 байта `05 00`.
pub fn parse_socks_method_reply(buf: &[u8]) -> Option<Result<(), u8>> {
    parse_socks_status(buf)
}

/// Разбор реплая на CONNECT: статус во втором байте (полный реплай от FQDN
/// — 5+len+2 байта, для решения нам хватает статуса).
pub fn parse_socks_connect_reply(buf: &[u8]) -> Option<Result<(), u8>> {
    parse_socks_status(buf)
}

fn parse_socks_status(buf: &[u8]) -> Option<Result<(), u8>> {
    if buf.len() < 2 {
        return None;
    }
    if buf[0] != 0x05 {
        return Some(Err(buf[0]));
    }
    Some(if buf[1] == 0x00 { Ok(()) } else { Err(buf[1]) })
}

/// `<query xmlns=bytestreams/>` из станции. Терпимо к уровню: `xmpp_parsers`
/// в `Iq::Set`/`Iq::Result` кладёт в payload саму `<query/>`, а wire-разбор
/// (activate-ответ прокси) даёт `<iq/>` целиком — обе формы приходят к одним
/// экстракторам, и путать их тестами по проводам пришлось бы годами.
fn s5b_query<'a>(iq: &'a Element) -> Option<&'a Element> {
    if iq.is("query", NS_BYTESTREAMS) {
        return Some(iq);
    }
    iq.children().find(|el| el.is("query", NS_BYTESTREAMS))
}

/// sid из query (offer/result/activate — любой).
pub fn query_sid(iq: &Element) -> Option<String> {
    Some(s5b_query(iq)?.attr("sid")?.to_owned())
}

/// streamhost'ы из входящего offer'а (мы Target).
pub fn streamhosts_from_offer(iq: &Element) -> Vec<(String, String, u16)> {
    let Some(query) = s5b_query(iq) else {
        return Vec::new();
    };
    query
        .children()
        .filter(|el| el.is("streamhost", NS_BYTESTREAMS))
        .filter_map(|el| {
            let jid = el.attr("jid").unwrap_or_default().to_owned();
            let host = el.attr("host")?.to_owned();
            let port = el.attr("port")?.parse().ok()?;
            Some((jid, host, port))
        })
        .collect()
}

/// JID прокси, который выбрал пир (streamhost-used в result'е).
pub fn streamhost_used(iq: &Element) -> Option<String> {
    let query = s5b_query(iq)?;
    let used = query
        .children()
        .find(|el| el.is("streamhost-used", NS_BYTESTREAMS))?;
    Some(used.attr("jid")?.to_owned())
}

/// host:port прокси из ответа на IQ-get query (§3.2 — адрес отдаёт сам
/// компонент).
pub fn proxy_addr_from_query_iq(iq: &Element) -> Option<(String, u16)> {
    let query = s5b_query(iq)?;
    let host = query
        .children()
        .find(|el| el.is("streamhost", NS_BYTESTREAMS))?;
    Some((host.attr("host")?.to_owned(), host.attr("port")?.parse().ok()?))
}

/// target из `<activate/>` — для тестов и будущих прокси-сценариев; TUI
/// прокси не является и на проводе это читает только сам прокси.
pub fn activate_target(iq: &Element) -> Option<String> {
    let query = s5b_query(iq)?;
    let activate = query
        .children()
        .find(|el| el.is("activate", NS_BYTESTREAMS))?;
    let text = activate.text();
    (!text.is_empty()).then_some(text)
}

/// Кандидаты в прокси из `<query disco#items>` домена (§3.2, элемент query —
/// как в `is_http_upload_service`): берём все JID'ы — component-сервисы не
/// подписывают items фичами, фильтрация по identity случится на disco#info.
pub fn proxy_candidates(items: &Element) -> Vec<String> {
    items
        .children()
        .into_iter()
        .filter(|el| el.is("item", crate::xep_0363::NS_DISCO_ITEMS))
        .filter_map(|el| {
            let jid = el.attr("jid")?.to_owned();
            (!jid.is_empty()).then_some(jid)
        })
        .collect()
}

/// disco#info сервиса (`<query disco#info>`Element) — прокси S5B? Нужны и
/// фича, и identity (slixmpp сверяет именно identity, мы строже — и то и
/// то).
pub fn is_s5b_service(info: &Element) -> bool {
    let mut feature = false;
    let mut identity = false;
    for child in info.children().into_iter() {
        if child.is("feature", crate::xep_0363::NS_DISCO_INFO)
            && child.attr("var") == Some(NS_BYTESTREAMS)
        {
            feature = true;
        }
        if child.is("identity", crate::xep_0363::NS_DISCO_INFO)
            && child.attr("category") == Some(PROXY_CATEGORY)
            && child.attr("type") == Some(PROXY_TYPE)
        {
            identity = true;
        }
    }
    feature && identity
}

/// Политика приёма S5B (`FT_S5B_ACCEPT`, как у IBB — по умолчанию выкл):
/// `off`/пусто — отказ, `on`/`1` — всем, `to` — тем, кому мы писали первыми
/// (флаг `trusted` вычисляющий передаёт), `jid1,jid2` — точный список.
pub fn accept_policy(value: &str, peer_bare: &str, trusted: bool) -> bool {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("off") || value == "0" {
        return false;
    }
    if value.eq_ignore_ascii_case("on") || value == "1" || value.eq_ignore_ascii_case("all") {
        return true;
    }
    if value.eq_ignore_ascii_case("to") {
        return trusted;
    }
    value.split(',').any(|jid| {
        let jid = jid.trim();
        !jid.is_empty() && jid.eq_ignore_ascii_case(peer_bare)
    })
}

/// Идентификатор сессии: не пересекается с IBB (`ibb-*`) и upload (`upload-*`).
pub fn new_s5b_sid(counter: u64) -> String {
    let mut bytes = [0u8; 4];
    rand::Rng::fill(&mut rand::thread_rng(), &mut bytes);
    format!("s5b-{counter}-{}", hex_lower(&bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> Element {
        xml.parse::<Element>().expect("test fixture must parse")
    }

    /// xmltree требует xmlns на корне; на проводе `jabber:client` дописывает
    /// транспорт — тестовые станцы оборачиваем так же.
    fn with_client_ns(xml: &str) -> String {
        xml.replacen("<iq ", "<iq xmlns='jabber:client' ", 1)
    }

    #[test]
    fn dest_hash_matches_known_vectors() {
        // SHA1("abc") из RFC 3174 — проверка самого хеша и hex-рендера.
        let mut context = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
        context.update(b"abc");
        assert_eq!(
            hex_lower(context.finish().as_ref()),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        // Вектор §7 (MUC-пример): тот же конструктор, другой преобраз.
        assert_eq!(
            dest_hash(
                "yia72g3v49j7",
                "requester@example.com/foo",
                "room@conference.example.net/Tget"
            ),
            "416781edf1ae50bad01cb8509ba35b43952bc345"
        );
        // Порядок и регистр значимы.
        assert_ne!(
            dest_hash("s", "a@b/c", "d@e/f"),
            dest_hash("s", "d@e/f", "a@b/c")
        );
        assert_ne!(dest_hash("s", "a@b/c", "d@e/f"), dest_hash("s", "A@b/c", "d@e/f"));
    }

    #[test]
    fn socks_frames_are_exact() {
        assert_eq!(SOCKS_GREETING, [0x05, 0x01, 0x00]);
        let frame = socks_connect_frame("416781edf1ae50bad01cb8509ba35b43952bc345");
        assert_eq!(&frame[0..5], &[0x05, 0x01, 0x00, 0x03, 40]);
        assert_eq!(&frame[5..45], b"416781edf1ae50bad01cb8509ba35b43952bc345");
        assert_eq!(&frame[45..], b"\x00\x00");
        assert_eq!(frame.len(), 47);
    }

    #[test]
    fn socks_replies_parse() {
        assert_eq!(parse_socks_method_reply(&[0x05]), None);
        assert_eq!(parse_socks_method_reply(&[0x05, 0x00]), Some(Ok(())));
        assert_eq!(parse_socks_method_reply(&[0x05, 0xFF]), Some(Err(0xFF)));
        assert_eq!(parse_socks_method_reply(&[0x09, 0x00]), Some(Err(0x09)));
        // Полный реплай FQDN: 05 00 00 03 <len> <fqdn> <port2>.
        let mut reply = vec![0x05, 0x00, 0x00, 0x03, 0x04];
        reply.extend_from_slice(b"aaaa");
        reply.extend_from_slice(&[0x13, 0x88]);
        assert_eq!(parse_socks_connect_reply(&reply), Some(Ok(())));
        assert_eq!(parse_socks_connect_reply(&[0x05, 0x02]), Some(Err(0x02)));
        assert_eq!(parse_socks_connect_reply(&[0x05]), None);
    }

    #[test]
    fn offer_iq_shape_and_roundtrip() {
        let xml = build_offer_iq(
            "s5bof-1",
            "peer@localhost/peer",
            "s5b-1-abcd0123",
            &[("proxy.localhost".into(), "127.0.0.1".into(), 5000u16)],
        );
        assert!(xml.starts_with(
            "<iq type='set' xmlns='jabber:client' id='s5bof-1' to='peer@localhost/peer'>"
        ));
        // mode отсутствует намеренно (tcp — дефолт).
        assert!(!xml.contains("mode="));
        let iq = parse(&xml);
        assert_eq!(query_sid(&iq).as_deref(), Some("s5b-1-abcd0123"));
        let hosts = streamhosts_from_offer(&iq);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0], ("proxy.localhost".into(), "127.0.0.1".into(), 5000));
        // Чужой NS не читается.
        let other = parse("<iq type='set' xmlns='jabber:client'><query xmlns='http://jabber.org/protocol/ibb' sid='x'/></iq>");
        assert_eq!(query_sid(&other), None);
        assert!(streamhosts_from_offer(&other).is_empty());
    }

    #[test]
    fn offer_result_and_activate_roundtrip() {
        let result =
            build_offer_result_xml("s5bof-2", "s5b-2-ff", "proxy.localhost", "peer@x/y");
        let iq = parse(&with_client_ns(&result));
        assert_eq!(iq.attr("type"), Some("result"));
        // Ответ без адреса сервер не доставит — `to` обязателен в конструкторе.
        assert_eq!(iq.attr("to"), Some("peer@x/y"));
        assert_eq!(query_sid(&iq).as_deref(), Some("s5b-2-ff"));
        assert_eq!(streamhost_used(&iq).as_deref(), Some("proxy.localhost"));

        let activate =
            build_activate_iq("s5bact-1", "proxy.localhost", "s5b-1-x", "peer@localhost/peer");
        // Станца уходит по голому TCP — NS обязан быть на корне.
        assert!(activate.contains("xmlns='jabber:client'"));
        let iq = parse(&activate);
        assert_eq!(iq.attr("type"), Some("set"));
        assert_eq!(iq.attr("to"), Some("proxy.localhost"));
        // from намеренно нет: сервер подставит на входе в компонент.
        assert!(iq.attr("from").is_none());
        assert_eq!(
            activate_target(&iq).as_deref(),
            Some("peer@localhost/peer")
        );
    }

    #[test]
    fn proxy_addr_and_candidates_parse() {
        let iq = parse(
            "<iq type='result' id='s5bh-1' from='proxy.localhost' xmlns='jabber:client'>\
             <query xmlns='http://jabber.org/protocol/bytestreams'>\
             <streamhost jid='proxy.localhost' host='127.0.0.1' port='5000'/></query></iq>",
        );
        assert_eq!(
            proxy_addr_from_query_iq(&iq),
            Some(("127.0.0.1".to_owned(), 5000))
        );

        let items = parse(
            "<iq type='result' xmlns='jabber:client'><query xmlns='http://jabber.org/protocol/disco#items'>\
             <item jid='proxy.localhost'/><item jid='upload.localhost'/>\
             <item jid=''/></query></iq>",
        );
        let items_query = items
            .children()
            .find(|el| el.is("query", crate::xep_0363::NS_DISCO_ITEMS))
            .expect("query");
        assert_eq!(
            proxy_candidates(items_query),
            vec!["proxy.localhost".to_owned(), "upload.localhost".to_owned()]
        );

        let info = parse(
            "<iq type='result' xmlns='jabber:client'><query xmlns='http://jabber.org/protocol/disco#info'>\
             <identity category='proxy' type='bytestreams' name='SOCKS5 Bytestreams Service'/>\
             <feature var='http://jabber.org/protocol/bytestreams'/></query></iq>",
        );
        let info_query = info
            .children()
            .find(|el| el.is("query", crate::xep_0363::NS_DISCO_INFO))
            .expect("query");
        assert!(is_s5b_service(info_query));
        // Только фича или только identity — не прокси.
        assert!(!is_s5b_service(&parse(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
             <feature var='http://jabber.org/protocol/bytestreams'/></query>"
        )));
        assert!(!is_s5b_service(&parse(
            "<query xmlns='http://jabber.org/protocol/disco#info'>\
             <identity category='proxy' type='bytestreams'/></query>"
        )));
    }

    #[test]
    fn accept_policy_table() {
        assert!(!accept_policy("", "peer@localhost", false));
        assert!(!accept_policy("off", "peer@localhost", true));
        assert!(!accept_policy("0", "peer@localhost", true));
        assert!(accept_policy("on", "anyone@x", false));
        assert!(accept_policy("1", "anyone@x", false));
        assert!(accept_policy("to", "peer@localhost", true));
        assert!(!accept_policy("to", "stranger@localhost", false));
        assert!(accept_policy("a@b, peer@localhost ", "peer@localhost", false));
        assert!(!accept_policy("a@b", "peer@localhost", true));
    }

    #[test]
    fn sid_namespaced_and_unique() {
        let a = new_s5b_sid(7);
        let b = new_s5b_sid(7);
        assert!(a.starts_with("s5b-7-"));
        assert_eq!(a.len(), "s5b-7-".len() + 8);
        assert_ne!(a, b);
    }
}
