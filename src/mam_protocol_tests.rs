//! MAM на уровне провода: чем именно наполняется `<iq type='set'>` и что мы
//! вытаскиваем из ответа сервера.
//!
//! `mam_tests.rs` покрывает поведение приложения; то не видно байтов, которые
//! уходит на сервер, а читает их именно сервер. Здесь — сверка с XEP-0313 §4
//! (`research/xeps/xep-0313.xml`), XEP-0059 §2, XEP-0004, XEP-0297 и
//! RFC 6120 §8.2 (текст ошибки), по трём группам: сборка запроса, разбор
//! выкладки/`<fin/>`, отказ сервера.

use crate::mam::{MamEngine, MamEvent, MamUserCmd};
use crate::xmpp::stanza_error_reason;
use crate::xep_0313::{mam_fin_page, mam_query_to, mam_query_xml, MamQuery, RSM_NS};
use std::str::FromStr;
use xmpp_parsers::jid::{BareJid, Jid};
use xmpp_parsers::stanza_error::{DefinedCondition, ErrorType, StanzaError};

const MAM_NS: &str = "urn:xmpp:mam:2";
const DATA_NS: &str = "jabber:x:data";
const STANZA_NS: &str = "urn:ietf:params:xml:ns:xmpp-stanzas";

// ---------------------------------------------------------------------------
// Хелперы
// ---------------------------------------------------------------------------

fn jid(s: &str) -> Jid {
    Jid::from_str(s).unwrap_or_else(|e| panic!("не JID {s}: {e}"))
}

/// Запрос с разумными значениями по умолчанию; дальше правим нужное поле.
fn query(target: &Jid) -> MamQuery<'_> {
    MamQuery {
        target,
        start: None,
        end: None,
        max: 50,
        groupchat: false,
        no_with_filter: false,
        rsm_before: None,
        rsm_after: None,
        queryid: None,
    }
}

/// Нагрузку IQ обязана разбирать не только наша сборка, но и чужой парсер.
fn payload(q: &MamQuery) -> minidom::Element {
    let xml = mam_query_xml(q);
    xml.parse()
        .unwrap_or_else(|e| panic!("запрос неразбираем как XML: {e}\n{xml}"))
}

fn form(query: &minidom::Element) -> &minidom::Element {
    query
        .children()
        .find(|c| c.is("x", DATA_NS))
        .expect("форма <x xmlns='jabber:x:data'> в запросе обязательна (XEP-0313 §4.1)")
}

fn field<'a>(x: &'a minidom::Element, var: &str) -> Option<&'a minidom::Element> {
    x.children()
        .find(|c| c.is("field", DATA_NS) && c.attr("var") == Some(var))
}

fn field_value(x: &minidom::Element, var: &str) -> Option<String> {
    field(x, var).map(|f| {
        f.children()
            .find(|c| c.is("value", DATA_NS))
            .map(|v| v.text())
            .unwrap_or_default()
    })
}

fn rsm(query: &minidom::Element) -> Option<&minidom::Element> {
    query.children().find(|c| c.is("set", RSM_NS))
}

fn rsm_names(set: &minidom::Element) -> Vec<String> {
    set.children().map(|c| c.name().to_string()).collect()
}

fn fin(xml: &str) -> minidom::Element {
    xml.parse().expect("тестовый <fin/> обязан разбираться")
}

fn engine() -> MamEngine {
    MamEngine::new(crate::mam::MamConfig::default())
}

// ---------------------------------------------------------------------------
// Сборка запроса (XEP-0313 §4.1, XEP-0004, XEP-0059 §2.2)
// ---------------------------------------------------------------------------

#[test]
fn t_query_carries_mam2_namespace_and_a_submittable_form() {
    let target = jid("alice@example.org");
    let q = payload(&query(&target));
    assert!(q.is("query", MAM_NS), "корень — <query xmlns='{MAM_NS}'>");
    let x = form(&q);
    assert_eq!(
        x.attr("type"),
        Some("submit"),
        "форма по XEP-0004 §1 не отправляется без type='submit'"
    );
}

#[test]
fn t_query_form_type_field_is_hidden_and_names_the_archive() {
    let target = jid("alice@example.org");
    let q = payload(&query(&target));
    let x = form(&q);
    let ft = field(x, "FORM_TYPE").expect("FORM_TYPE обязателен (XEP-0313 §4.1)");
    assert_eq!(
        ft.attr("type"),
        Some("hidden"),
        "FORM_TYPE обязан быть type='hidden' (XEP-0004 §3.3, XEP-0068) — иначе \
         сервер вправе принять поле за обычный фильтр"
    );
    assert_eq!(
        field_value(x, "FORM_TYPE").as_deref(),
        Some(MAM_NS),
        "значение FORM_TYPE = namespace архива, за которым мы обращаемся"
    );
}

#[test]
fn t_query_filters_personal_archive_by_bare_jid() {
    let target = jid("alice@example.org/телефон");
    let q = payload(&query(&target));
    assert_eq!(
        field_value(form(&q), "with").as_deref(),
        Some("alice@example.org"),
        "сервер сравнивает `with` с to/from станции — ресурс только сузил бы выборку"
    );
}

#[test]
fn t_query_omits_with_for_a_room_archive() {
    let room = jid("room@conference.example");
    let mut q = query(&room);
    q.groupchat = true;
    let built = payload(&q);
    assert!(
        field(form(&built), "with").is_none(),
        "архив комнаты — один участник на комнату; `with` тут отсекал бы реплики \
         собеседника, которого мы и хотим прочитать"
    );
}

#[test]
fn t_query_omits_with_when_the_server_prefers_no_filter() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.no_with_filter = true;
    let built = payload(&q);
    assert!(
        field(form(&built), "with").is_none(),
        "часть серверов на `with` отвечает пустой выкладкой — для этого режима \
         фильтр снимается целиком"
    );
}

#[test]
fn t_query_passes_start_verbatim_and_end_as_xep0082() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.start = Some("2020-01-01T00:00:00Z");
    q.end = Some(1_577_836_800 + 3600);
    let built = payload(&q);
    let x = form(&built);
    assert_eq!(
        field_value(x, "start").as_deref(),
        Some("2020-01-01T00:00:00Z")
    );
    let end = field_value(x, "end").expect("`end` обязан попасть в форму");
    assert_eq!(
        crate::xmpp::parse_xep0082_stamp(&end),
        Some(1_577_836_800 + 3600),
        "`end` — unix-время, на проводе оно обязано быть штампом XEP-0082"
    );
}

#[test]
fn t_query_drops_an_unformattable_end_instead_of_failing() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.end = Some(i64::MAX);
    let built = payload(&q);
    assert!(
        field_value(form(&built), "end").is_none(),
        "непомечаемую дату проще молча опустить, чем отправить мусор и получить \
         feature-not-implemented на весь запрос"
    );
}

#[test]
fn t_query_asks_the_last_page_with_an_empty_before() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_before = Some("");
    let built = payload(&q);
    let set = rsm(&built).expect("`max > 0` ⇒ <set/> обязан быть");
    assert_eq!(rsm_names(set), vec!["max", "before"]);
    let before = set
        .children()
        .find(|c| c.is("before", RSM_NS))
        .unwrap();
    assert_eq!(before.text(), "", "пустой <before/> — XEP-0059 §2.4: последняя страница");
    assert!(before.children().next().is_none());
}

#[test]
fn t_query_pages_backward_from_a_uid() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_before = Some("rrrrrrrrrrrr-1");
    let built = payload(&q);
    let set = rsm(&built).expect("<set/>");
    assert_eq!(
        set.children()
            .find(|c| c.is("before", RSM_NS))
            .map(|c| c.text()),
        Some("rrrrrrrrrrrr-1".to_string())
    );
}

#[test]
fn t_query_pages_forward_with_after() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_after = Some("rrrrrrrrrrrr-9");
    let built = payload(&q);
    let set = rsm(&built).expect("<set/>");
    assert_eq!(rsm_names(set), vec!["max", "after"]);
}

#[test]
fn t_query_never_sends_both_cursors() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_before = Some("uid-a");
    q.rsm_after = Some("uid-b");
    let built = payload(&q);
    let set = rsm(&built).expect("<set/>");
    let cursors: Vec<String> = rsm_names(set)
        .into_iter()
        .filter(|n| n == "before" || n == "after")
        .collect();
    assert_eq!(
        cursors.len(),
        1,
        "XEP-0059 §2.3: `before` и `after` вместе недопустимы — сервер отверг бы \
         весь запрос. Пришли: {cursors:?}"
    );
}

#[test]
fn t_query_without_max_asks_for_an_unbounded_page() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.max = 0;
    q.rsm_before = Some("");
    let built = payload(&q);
    assert!(
        rsm(&built).is_none(),
        "max = 0 значит «не ограничивать»; пустой <set/> сервер читает как \
         «страница нулевого размера» и отвечает пусто"
    );
}

#[test]
fn t_rsm_max_precedes_the_cursor() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_before = Some("uid");
    let built = payload(&q);
    let set = rsm(&built).expect("<set/>");
    assert_eq!(
        rsm_names(set),
        vec!["max", "before"],
        "примеры XEP-0059 §2.2 ставят <max/> первым, а часть серверов порядок \
         детей в <set/> не переставляет"
    );
}

#[test]
fn t_query_escapes_markup_in_a_server_cursor() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.rsm_after = Some("a&b<c>d");
    let xml = mam_query_xml(&q);
    assert!(
        xml.contains("a&amp;b&lt;c&gt;d"),
        "курсор — данные сервера; голый `&` ломает разбор нашей же станции \
         (`MAM query parse error`), и выгрузка молча не начинается:\n{xml}"
    );
    let built = payload(&q);
    assert_eq!(
        rsm(&built)
            .and_then(|s| s.children().find(|c| c.is("after", RSM_NS)))
            .map(|c| c.text()),
        Some("a&b<c>d".to_string()),
        "после разбора курсор обязан восстановиться дословно"
    );
}

#[test]
fn t_query_escapes_markup_in_the_start_bound() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.start = Some("2020-01-01T00:00:00Z</value></field><field var='x'>");
    let xml = mam_query_xml(&q);
    let built = payload(&q);
    assert_eq!(
        field_value(form(&built), "start").as_deref(),
        Some("2020-01-01T00:00:00Z</value></field><field var='x'>"),
        "`mam.since` читается из конфига пользователя: разбирается как дата или \
         игнорируется, но разорвать форму не имеет права"
    );
    assert!(
        field(form(&built), "x").is_none(),
        "поле не должно появиться из текста другого поля"
    );
    assert!(!xml.contains("<field var='x'>"));
}

#[test]
fn t_room_archive_is_queried_at_the_room() {
    let room = jid("room@conference.example");
    let server: BareJid = "me@example.org".parse().unwrap();
    assert_eq!(
        mam_query_to(true, &room, &server),
        room,
        "XEP-0313 §3.3: архив комнаты живёт на bare-JID самой комнаты"
    );
}

#[test]
fn t_personal_archive_is_queried_at_the_users_own_server() {
    let peer = jid("alice@example.org/phone");
    let server: BareJid = "me@example.org".parse().unwrap();
    assert_eq!(
        Jid::from(server.clone()),
        mam_query_to(false, &peer, &server),
        "личный архив просим у своего сервера, а не у сервера собеседника, \
         и голым JID'ом: ресурс только помешал бы"
    );
}

// ---------------------------------------------------------------------------
// Разбор `<fin/>` и RSM-страницы (XEP-0313 §4.2, XEP-0059 §2)
// ---------------------------------------------------------------------------

#[test]
fn t_fin_page_reports_the_cursors_of_a_truncated_page() {
    let f = fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='false'>
             <set xmlns='http://jabber.org/protocol/rsm'>
               <count>120</count><index>0</index>
               <first u='50'>uid-100</first><last>uid-149</last>
               <after>uid-149</after>
             </set>
           </fin>"#,
    );
    let page = mam_fin_page(&f).expect("это <fin/> архива");
    assert!(!page.complete, "complete='false' — страница обрезана");
    assert_eq!(page.rsm_after.as_deref(), Some("uid-149"));
    assert_eq!(
        page.rsm_first.as_deref(),
        Some("uid-100"),
        "<first/> — самый старый UID страницы: backward-курсор берётся из него"
    );
}

#[test]
fn t_backward_page_carries_first_and_no_after() {
    let f = fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='false'>
             <set xmlns='http://jabber.org/protocol/rsm'>
               <first>uid-40</first><last>uid-89</last>
             </set>
           </fin>"#,
    );
    let page = mam_fin_page(&f).expect("<fin/>");
    assert_eq!(page.rsm_first.as_deref(), Some("uid-40"));
    assert_eq!(
        page.rsm_after, None,
        "на backward-запрос сервер <after/> не шлёт — подменять курсор значением \
         из <last/> нельзя, иначе пагинация встанет на место"
    );
}

#[test]
fn t_fin_page_without_rsm_is_still_a_page() {
    let f = fin(r#"<fin xmlns='urn:xmpp:mam:2' complete='true'/>"#);
    let page = mam_fin_page(&f).expect("<fin/>");
    assert!(page.complete);
    assert_eq!(page.rsm_after, None);
    assert_eq!(page.rsm_first, None);
}

#[test]
fn t_fin_page_status_and_complete_flag_never_disagree() {
    // Раньше `<fin/>` разбирался в двух местах независимо, и complete='maybe'
    // давал пользователю «replay complete», а движку — «неполно».
    //
    // Ожидания — прямо из §4.2: полная страница только `complete='true'`,
    // «otherwise» сервер обязан либо omit атрибут, либо поставить 'false'.
    for (attr, expect) in [
        ("", false),
        (" complete='true'", true),
        (" complete='false'", false),
        (" complete='maybe'", false),
        (" complete='TRUE'", false),
    ] {
        let xml = format!("<fin xmlns='urn:xmpp:mam:2'{attr}/>");
        let f = fin(&xml);
        let page = mam_fin_page(&f).expect("<fin/>");
        assert_eq!(page.complete, expect, "атрибут {attr:?}");
        assert_eq!(
            page.status == "MAM: archive replay complete",
            page.complete,
            "строка статуса и флаг разошлись при атрибуте {attr:?}: пользователь \
             видит одно, движок решает по другому"
        );
    }
}

#[test]
fn t_fin_page_ignores_a_set_from_a_foreign_namespace() {
    let f = fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='false'>
             <set xmlns='jabber:iq:gateway'><after>не-rsm</after></set>
           </fin>"#,
    );
    let page = mam_fin_page(&f).expect("<fin/>");
    assert_eq!(
        page.rsm_after, None,
        "RSM узнаётся по пространству имён, а не по имени элемента"
    );
}

#[test]
fn t_fin_page_treats_an_empty_cursor_as_no_cursor() {
    let f = fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='false'>
             <set xmlns='http://jabber.org/protocol/rsm'><after></after></set>
           </fin>"#,
    );
    let page = mam_fin_page(&f).expect("<fin/>");
    assert_eq!(
        page.rsm_after, None,
        "пустой <after/> — не курсор: с ним уйдёт <after></after>, сервер вернёт \
         первую страницу, а мы позовём её снова — вечный цикл"
    );
}

#[test]
fn t_fin_page_of_a_foreign_mam_version_is_not_ours() {
    let f = fin(r#"<fin xmlns='urn:xmpp:mam:1' complete='true'/>"#);
    assert!(
        mam_fin_page(&f).is_none(),
        "мы говорим по mam:2; fin более старой версии принять нельзя — атрибуты \
         и семантика курсоров там другие"
    );
}

// ---------------------------------------------------------------------------
// Отказ сервера (RFC 6120 §8.3.3; XEP-0313 называет лишь item-not-found)
// ---------------------------------------------------------------------------

/// `<error/>` таким, каким его видит наш код: `xmpp-parsers` разбирает станцию
/// целиком, и до приложения доходит [`StanzaError`], а не XML.
fn stanza_error(
    condition: DefinedCondition,
    texts: &[(&str, &str)],
) -> StanzaError {
    StanzaError {
        type_: ErrorType::Cancel,
        by: None,
        defined_condition: condition,
        texts: texts
            .iter()
            .map(|(lang, note)| (lang.to_string(), note.to_string()))
            .collect(),
        other: None,
    }
}

/// Разобрать `<iq type='error'/>` так, как его разбирает поток.
fn error_iq(xml: &str) -> xmpp_parsers::iq::Iq {
    let elem: minidom::Element = xml.parse().expect("станция корректна");
    xmpp_parsers::iq::Iq::try_from(elem).expect("error-Iq разбирается")
}

#[test]
fn t_stanza_error_prefers_the_human_readable_text() {
    let e = stanza_error(
        DefinedCondition::NotAcceptable,
        &[("en", "RSM cursors are mutually exclusive")],
    );
    assert_eq!(
        stanza_error_reason(&e),
        "RSM cursors are mutually exclusive",
        "`<text/>` говорливее кода — показываем его"
    );

    // Язык без `xml:lang` — каноничная форма; её показываем и когда сервер
    // приложил перевод на чужой язык.
    let both = stanza_error(
        DefinedCondition::NotAcceptable,
        &[("en", "English note"), ("", "Форма неполная")],
    );
    assert_eq!(stanza_error_reason(&both), "Форма неполная");
}

#[test]
fn t_stanza_error_trims_the_note_and_survives_whitespace() {
    // Серверы форматируют ответ с переносами строки — статус не должен
    // разваливаться на несколько строк ленты.
    let padded = stanza_error(
        DefinedCondition::NotAcceptable,
        &[("", "  форма неполная \n")],
    );
    assert_eq!(stanza_error_reason(&padded), "форма неполная");

    let blank = stanza_error(DefinedCondition::ItemNotFound, &[("", "   ")]);
    assert_eq!(
        stanza_error_reason(&blank),
        "item-not-found",
        "пустой `<text/>` — не сообщение: молчать вместо причины хуже, чем код"
    );
}

#[test]
fn t_stanza_error_names_the_condition_when_there_is_no_text() {
    let cases: &[(DefinedCondition, &str)] = &[
        (DefinedCondition::BadRequest, "bad-request"),
        (DefinedCondition::Conflict, "conflict"),
        (DefinedCondition::FeatureNotImplemented, "feature-not-implemented"),
        (DefinedCondition::Forbidden, "forbidden"),
        (DefinedCondition::Gone { new_address: None }, "gone"),
        (DefinedCondition::InternalServerError, "internal-server-error"),
        (DefinedCondition::ItemNotFound, "item-not-found"),
        (DefinedCondition::JidMalformed, "jid-malformed"),
        (DefinedCondition::NotAcceptable, "not-acceptable"),
        (DefinedCondition::NotAllowed, "not-allowed"),
        (DefinedCondition::NotAuthorized, "not-authorized"),
        (DefinedCondition::PolicyViolation, "policy-violation"),
        (DefinedCondition::RecipientUnavailable, "recipient-unavailable"),
        (DefinedCondition::Redirect { new_address: None }, "redirect"),
        (DefinedCondition::RegistrationRequired, "registration-required"),
        (DefinedCondition::RemoteServerNotFound, "remote-server-not-found"),
        (DefinedCondition::RemoteServerTimeout, "remote-server-timeout"),
        (DefinedCondition::ResourceConstraint, "resource-constraint"),
        (DefinedCondition::ServiceUnavailable, "service-unavailable"),
        (DefinedCondition::SubscriptionRequired, "subscription-required"),
        (DefinedCondition::UndefinedCondition, "undefined-condition"),
        (DefinedCondition::UnexpectedRequest, "unexpected-request"),
    ];
    for (cond, name) in cases {
        assert_eq!(
            stanza_error_reason(&stanza_error(cond.clone(), &[])),
            *name,
            "без `<text/>` у пользователя остаётся только код условия — его и \
             надо показать, а не «⚠ MAM error (mam-7)»"
        );
    }
}

#[test]
fn t_error_iq_from_the_wire_reaches_the_same_reason() {
    let iq = error_iq(&format!(
        r#"<iq type='error' id='mam-7' to='me@example.org/tui' xmlns='jabber:client'>
             <error type='cancel'>
               <service-unavailable xmlns='{STANZA_NS}'/>
             </error>
           </iq>"#
    ));
    assert_eq!(
        crate::xmpp::extract_iq_error_text(&iq),
        "service-unavailable",
        "`Iq::Error.payload` — это приложенный сервером исходный запрос, а не \
         `<error/>`: читать причину надо из разобранного `StanzaError`, иначе \
         любая отказная станция назовётся «unknown error»"
    );

    let talkative = error_iq(&format!(
        r#"<iq type='error' id='mam-8' xmlns='jabber:client'>
             <error type='modify'>
               <not-acceptable xmlns='{STANZA_NS}'/>
               <text xml:lang='en' xmlns='{STANZA_NS}'>cannot page forwards and backwards</text>
             </error>
           </iq>"#
    ));
    assert_eq!(
        crate::xmpp::extract_iq_error_text(&talkative),
        "cannot page forwards and backwards"
    );
}

#[test]
fn t_error_iq_without_a_defined_condition_is_not_an_iq_error() {
    // RFC 6120 §8.3.2 делает условие обязательным, а `xmpp-parsers` требует его
    // на уровне типа: станция без условия (или с одним прикладным условием в
    // чужом пространстве имён) не разбирается в `Iq` вовсе. Значит ветки
    // «условия нет» у нас не бывает — и молчать о причине может только станция,
    // которая вообще не дошла до разбора.
    for xml in [
        r#"<iq type='error' id='mam-9' xmlns='jabber:client'><error type='cancel'/></iq>"#,
        r#"<iq type='error' id='mam-10' xmlns='jabber:client'>
             <error type='cancel'><unsupported xmlns='urn:xmpp:example'/></error>
           </iq>"#,
    ] {
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(
            xmpp_parsers::iq::Iq::try_from(elem).is_err(),
            "станция без условия не должна притворяться `Iq::Error` с \
             выдуманным кодом: {xml}"
        );
    }
}

#[test]
fn t_refused_archive_closes_the_session_without_claiming_exhaustion() {
    let mut eng = engine();
    let peer = jid("alice@example.org");
    eng.handle_command(MamUserCmd::SyncAll {
        jid: peer.clone(),
        groupchat: false,
    });
    assert!(eng.has_session("alice@example.org"));

    let result = eng.fail_session(&jid("alice@example.org/phone"), "forbidden");
    let messages: Vec<&String> = result
        .events
        .iter()
        .filter_map(|e| match e {
            MamEvent::Complete { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(messages.len(), 1, "пользователю — ровно одна строка");
    assert!(
        messages[0].contains("forbidden"),
        "причина обязана быть в статусе, иначе остаётся «⚠ MAM error (mam-7)»: \
         {messages:?}"
    );
    assert!(result.commands.is_empty(), "отказ — не повод слать ещё запрос");
    assert!(
        !eng.has_session("alice@example.org"),
        "сессия обязана быть снята, иначе движок будет ждать её финиша вечно"
    );
    assert!(
        !eng.is_exhausted("alice@example.org"),
        "`exhausted` значит «дошли до начала архива». После отказа сервера этот \
         флаг запретил бы любую повторную попытку"
    );
    assert!(
        result
            .events
            .iter()
            .any(|e| matches!(e, MamEvent::SessionDone { .. })),
        "App обязан узнать, что сессия кончена, и сбросить prepend-состояние"
    );
}

#[test]
fn t_refused_archive_can_be_tried_again() {
    let mut eng = engine();
    let peer = jid("alice@example.org");
    eng.handle_command(MamUserCmd::SyncAll {
        jid: peer.clone(),
        groupchat: false,
    });
    eng.fail_session(&peer, "service-unavailable");
    let again = eng.handle_command(MamUserCmd::SyncAll {
        jid: peer.clone(),
        groupchat: false,
    });
    assert_eq!(
        again.commands.len(),
        1,
        "отказ сервера не должен выжигать архив: следующая попытка обязана уйти"
    );
}

#[test]
fn t_failure_without_a_session_says_nothing() {
    let mut eng = engine();
    let result = eng.fail_session(&jid("alice@example.org"), "timeout");
    assert!(
        result.events.is_empty() && result.commands.is_empty(),
        "запоздалый отказ (сессия уже завершена) не имеет права рисовать \
         «Архив недоступен» поверх «✓ Архив загружен»"
    );
}

// ---------------------------------------------------------------------------
// Стейт-машина: чем именно движок отвечает серверу (XEP-0313 §4.2, XEP-0059 §2)
// ---------------------------------------------------------------------------

const T0: i64 = 1_577_836_800; // 2020-01-01T00:00:00Z
const DAY: i64 = 86_400;

/// Один запрос страницы, разложенный по полям: сравнивать `Option<String>`
/// нагляднее, чем ветвить `match` по варианту enum на восемь полей.
#[derive(Debug)]
struct Page {
    to: Jid,
    max: u32,
    start: Option<i64>,
    end: Option<i64>,
    groupchat: bool,
    no_with_filter: bool,
    before: Option<String>,
    after: Option<String>,
}

fn page(result: &crate::mam::MamResult) -> Page {
    assert_eq!(
        result.commands.len(),
        1,
        "ожидался ровно один запрос, а в результате {:?}",
        result.commands
    );
    match &result.commands[0] {
        crate::xmpp::XmppCommand::RequestMam {
            to,
            max,
            start,
            end,
            groupchat,
            no_with_filter,
            rsm_before,
            rsm_after,
        } => Page {
            to: to.clone(),
            max: *max,
            start: *start,
            end: *end,
            groupchat: *groupchat,
            no_with_filter: *no_with_filter,
            before: rsm_before.clone(),
            after: rsm_after.clone(),
        },
        other => panic!("ожидался RequestMam, получено {other:?}"),
    }
}

fn statuses(result: &crate::mam::MamResult) -> Vec<String> {
    result
        .events
        .iter()
        .filter_map(|e| match e {
            MamEvent::Progress { message, .. } | MamEvent::Complete { message, .. } => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect()
}

fn is_session_done(result: &crate::mam::MamResult) -> bool {
    result
        .events
        .iter()
        .any(|e| matches!(e, MamEvent::SessionDone { .. }))
}

#[test]
fn t_latest_asks_for_the_last_page_and_stops_after_one() {
    let mut eng = engine();
    let first = eng.handle_command(MamUserCmd::Latest {
        jid: jid("alice@example.org"),
        until: None,
        groupchat: false,
    });
    let p = page(&first);
    assert_eq!(p.before.as_deref(), Some(""), "пустой <before/> = последние max станций");
    assert_eq!(p.after, None, "backward-пагинация не имеет права слать <after/>");
    assert_eq!(p.max, eng.config().page_size);
    assert_eq!(
        p.to,
        jid("alice@example.org"),
        "движок отдаёт адрес разговора как есть: переписывать его на \
         собственный сервер обязан xmpp-слой (`mam_query_to`, см. \
         t_personal_archive_is_queried_at_the_users_own_server). Если это \
         начнёт делать и движок, два слоя будут перетирать адрес друг друга"
    );

    // Сервер говорит «страниц обещано больше» — Latest всё равно кончает: он
    // обещал пользователю последние N сообщений, а не весь архив.
    let after = eng.on_finished(
        &jid("alice@example.org"),
        false,
        Some("uid-1".into()),
        None,
        0,
    );
    assert!(
        after.commands.is_empty(),
        "Latest обязан остановиться на первой странице, иначе активация буфера \
         вытянет архив целиком"
    );
    assert!(is_session_done(&after));
    assert!(statuses(&after)[0].contains("✓"), "{:?}", statuses(&after));
}

#[test]
fn t_latest_bounds_the_window_by_the_oldest_stored_message() {
    let mut eng = engine();
    let first = eng.handle_command(MamUserCmd::Latest {
        jid: jid("alice@example.org"),
        until: Some(T0),
        groupchat: false,
    });
    assert_eq!(
        page(&first).end,
        Some(T0),
        "`end` — нижняя граница буфера: просим то, чего локально ещё нет"
    );
}

#[test]
fn t_older_page_is_bounded_by_the_oldest_visible_message() {
    let mut eng = engine();
    let first = eng.handle_command(MamUserCmd::Older {
        jid: jid("alice@example.org"),
        from: T0,
        groupchat: false,
    });
    let p = page(&first);
    assert_eq!(p.end, Some(T0));
    // Обратный ход обязателен и без курсора: метки станций у клиента на этот
    // запрос ещё нет, но пустой `<before/>` (XEP-0059 §2.5 — «последняя
    // страница») задать обязан. Без него запрос становится ПРЯМЫМ, а прямой
    // запрос с одним лишь `end` сервер вправе открыть с самого начала архива:
    // на Prosody `/mam more` вместо страниц «позавчера» выкладывал 50 станций
    // 2019 года и затем зацикливался на `end`, равном самой ранней загруженной
    // метке (замер 2026-12-23, комната с историей 2019→2026). Прежнее
    // утверждение «время рулит» direction не обеспечивало.
    assert_eq!(
        p.before.as_deref(),
        Some(""),
        "страница раньше границы времени обязана запрашиваться назад"
    );
    assert_eq!(p.after, None);
}

#[test]
fn t_syncall_pages_backward_and_reads_the_cursor_from_first() {
    let mut eng = engine();
    let alice = jid("alice@example.org");
    let first = eng.handle_command(MamUserCmd::SyncAll {
        jid: alice.clone(),
        groupchat: true,
    });
    let p = page(&first);
    assert_eq!(p.before.as_deref(), Some(""));
    assert!(p.groupchat, "комнатный архив обязан помнить, что это комната");

    // Backward-страница: сервер присылает <first/>, <after/> на такой запрос
    // не положен (XEP-0059 §2.3).
    let next = eng.on_finished(&alice, false, None, Some("uid-40".into()), 0);
    let p = page(&next);
    assert_eq!(
        p.before.as_deref(),
        Some("uid-40"),
        "backward-курсор берётся из <first/>: значение <last/> вернуло бы нас на место"
    );
    assert_eq!(p.after, None);
    assert!(p.groupchat, "комнатный признак обязан дожить до второй страницы");

    let done = eng.on_finished(&alice, true, None, None, 0);
    assert!(done.commands.is_empty());
    assert!(eng.is_exhausted("alice@example.org"), "архив пройден до начала");
}

#[test]
fn t_resource_in_the_finish_iq_does_not_lose_the_session() {
    let mut eng = engine();
    eng.handle_command(MamUserCmd::SyncAll {
        jid: jid("alice@example.org"),
        groupchat: false,
    });
    let done = eng.on_finished(&jid("alice@example.org/телефон"), true, None, None, 0);
    assert!(
        is_session_done(&done),
        "сессия ключуется голой частью JID: fin с ресурсом обязан её найти, \
         иначе движок будет ждать её вечно"
    );
}

#[test]
fn t_fin_for_another_conversation_does_not_close_this_one() {
    let mut eng = engine();
    eng.handle_command(MamUserCmd::SyncAll {
        jid: jid("alice@example.org"),
        groupchat: false,
    });
    let result = eng.on_finished(&jid("bob@example.org"), true, None, None, 0);
    assert!(
        result.events.is_empty() && result.commands.is_empty(),
        "fin чужого архива не имеет права завершать сессию этого"
    );
    assert!(eng.has_session("alice@example.org"));
}

#[test]
fn t_backward_paging_stops_when_the_server_repeats_the_cursor() {
    let mut eng = engine();
    let alice = jid("alice@example.org");
    eng.handle_command(MamUserCmd::SyncAll {
        jid: alice.clone(),
        groupchat: false,
    });
    eng.on_finished(&alice, false, None, Some("uid-40".into()), 0);
    // Тот же курсор второй раз: сервер застрял (или отвечает одно и то же на
    // <before> самого старого uid). Просить его снова — вечный цикл.
    let stuck = eng.on_finished(&alice, false, None, Some("uid-40".into()), 0);
    assert!(
        stuck.commands.is_empty(),
        "неизменный курсор обязан оборвать пагинацию, иначе движок зациклится \
         на одной странице: {:?}",
        stuck.commands
    );
    assert!(is_session_done(&stuck), "и пользователю надо что-то показать");
}

#[test]
fn t_forward_fill_stops_when_the_cursor_stops_moving() {
    let mut eng = engine();
    let room = jid("room@conference.example");
    let first = eng.handle_command(MamUserCmd::FillGaps {
        jid: room.clone(),
        oldest: T0,
        now: T0 + DAY,
        groupchat: true,
    });
    let p = page(&first);
    assert_eq!(
        (p.start, p.end),
        (Some(T0), Some(T0 + DAY)),
        "time-range-запрос обязан нести обе границы сегмента"
    );
    assert_eq!(p.after, None, "первая страница сегмента идёт без курсора");

    let next = eng.on_finished(&room, false, Some("uid-5".into()), None, 0);
    assert_eq!(
        page(&next).after.as_deref(),
        Some("uid-5"),
        "внутри сегмента пагинация forward — по <after/>"
    );

    // Тот же курсор второй раз: сервер застрял.
    let stuck = eng.on_finished(&room, false, Some("uid-5".into()), None, 0);
    assert!(
        stuck.commands.is_empty(),
        "time-range-пагинация по неизменному <after/> — тот же вечный цикл, \
         что и в backward: {:?}",
        stuck.commands
    );
    assert!(!eng.is_filling("room@conference.example"), "сегмент надо закрыть");
}

#[test]
fn t_fillgaps_splits_the_range_into_daily_segments() {
    let eng_cfg = crate::mam::MamConfig {
        gap_fill_step_days: 1,
        ..Default::default()
    };
    let mut eng = MamEngine::new(eng_cfg);
    let room = jid("room@conference.example");
    let first = eng.handle_command(MamUserCmd::FillGaps {
        jid: room.clone(),
        oldest: T0,
        now: T0 + 3 * DAY,
        groupchat: true,
    });
    let p = page(&first);
    assert_eq!(
        (p.start, p.end),
        (Some(T0 + 2 * DAY), Some(T0 + 3 * DAY)),
        "первым идёт самый свежий сегмент"
    );
    assert!(
        p.no_with_filter,
        "комнатный архив по сегментам просится без `with` — с фильтром сервер \
         на часть сегментов отвечает пусто"
    );
    assert!(eng.is_filling("room@conference.example"));

    let second = eng.on_finished(&room, true, None, None, 0);
    let p = page(&second);
    assert_eq!(
        (p.start, p.end),
        (Some(T0 + DAY), Some(T0 + 2 * DAY)),
        "сегменты идут сверху вниз, от свежего к старому"
    );
    assert!(
        statuses(&second)[0].starts_with("→ Сегмент 1 [")
            && statuses(&second)[0].ends_with("], осталось 1"),
        "пользователь видит нумерацию сегментов и остаток: {:?}",
        statuses(&second)
    );

    let third = eng.on_finished(&room, true, None, None, 0);
    assert_eq!(
        (page(&third).start, page(&third).end),
        (Some(T0), Some(T0 + DAY)),
        "хвост диапазона обязан дойти ровно до oldest, без провала в прошлое"
    );
    let done = eng.on_finished(&room, true, None, None, 0);
    assert!(done.commands.is_empty(), "сегменты кончились — просить нечего");
    assert!(!eng.is_filling("room@conference.example"));
}

/// Личный архив по сегментам обязан фильтроваться по собеседнику. Без `with`
/// сервер отдаёт ВЕСЬ архив за интервал, и живьём (замер 2026-12-23 на
/// ejabberd 26.09, разбор — в `docs/PLAN-2026-12-22.md`, П.5) это выглядело
/// ровно как жалоба: `/mam fillgaps` в личном чате принёс реплики контакта,
/// которого в этом разговоре никогда не было, и поднял его вкладку.
#[test]
fn t_fillgaps_of_a_personal_chat_filters_by_the_peer() {
    let eng_cfg = crate::mam::MamConfig {
        gap_fill_step_days: 1,
        ..Default::default()
    };
    let mut eng = MamEngine::new(eng_cfg);
    let peer = jid("alice@example.org");
    let first = eng.handle_command(MamUserCmd::FillGaps {
        jid: peer.clone(),
        oldest: T0,
        now: T0 + 3 * DAY,
        groupchat: false,
    });
    assert!(
        !page(&first).no_with_filter,
        "личный gap-fill без `with` — это запрос всего архива за интервал, а \
         не одного разговора"
    );

    let second = eng.on_finished(&peer, true, None, None, 0);
    assert!(
        !page(&second).no_with_filter,
        "следующий сегмент того же разговора обязан нести фильтр, а не \
         комнатное поведение: {:?}",
        page(&second)
    );
}

#[test]
fn t_fillgaps_over_an_empty_range_says_so() {
    let mut eng = engine();
    let result = eng.handle_command(MamUserCmd::FillGaps {
        jid: jid("alice@example.org"),
        oldest: T0,
        now: T0,
        groupchat: false,
    });
    assert!(result.commands.is_empty());
    assert_eq!(statuses(&result), vec!["ℹ Пробел не найден."]);
    assert!(
        !eng.has_session("alice@example.org"),
        "не найден пробел — нечего и сессию держать"
    );
}

#[test]
fn t_expand_over_an_empty_range_says_so() {
    let mut eng = engine();
    let result = eng.handle_command(MamUserCmd::Expand {
        jid: jid("alice@example.org"),
        newest: T0,
        oldest: T0,
        groupchat: false,
    });
    assert!(result.commands.is_empty());
    assert_eq!(statuses(&result), vec!["ℹ Диапазон пуст."]);
    assert!(
        !eng.has_session("alice@example.org"),
        "пустой диапазон не имеет права оставлять висящую сессию: guard \
         `has_session` запретил бы любую следующую докачку этого JID"
    );
}

#[test]
fn t_expand_wants_another_round_only_until_the_round_budget_runs_out() {
    let eng_cfg = crate::mam::MamConfig {
        max_expand_rounds: 1,
        min_messages: 100,
        ..Default::default()
    };
    let mut eng = MamEngine::new(eng_cfg);
    let alice = jid("alice@example.org");
    eng.handle_command(MamUserCmd::Expand {
        jid: alice.clone(),
        newest: T0 - DAY,
        oldest: T0,
        groupchat: false,
    });
    let short = eng.on_finished(&alice, true, None, None, 1);
    assert!(
        short.commands.is_empty() && !is_session_done(&short),
        "первого раунда мало — движок обязан отдать решение App: {:?}",
        statuses(&short)
    );
    assert!(statuses(&short)[0].contains("1 сообщений из 100"));

    let next = eng.handle_command(MamUserCmd::ExpandNext {
        jid: alice.clone(),
        start: T0 - 2 * DAY,
        end: T0 - DAY,
        groupchat: false,
    });
    assert_eq!(
        next.commands.len(),
        1,
        "второй раунд обязан уйти на сервер: {:?}",
        statuses(&next)
    );
    let again = eng.on_finished(&alice, true, None, None, 1);
    assert!(
        is_session_done(&again),
        "бюджет раундов кончается — сессия закрывается, а не расширяется вечно; \
         события: {:?}, команды: {:?}",
        again.events,
        again.commands
    );
}

/// `Expand { newest, oldest }` принимает границу окна так, как её передаёт
/// приложение: `newest` — нижняя граница (ниже самого старого, что уже есть),
/// `oldest` — верхняя. Имена смотрят в другую сторону, чем значения, но
/// разворачивать их в тесте значит расходиться с местом вызова.
#[test]
fn t_expand_splits_the_window_below_the_oldest_stored_message() {
    let mut eng = engine();
    let alice = jid("alice@example.org");
    let first = eng.handle_command(MamUserCmd::Expand {
        jid: alice.clone(),
        newest: T0 - 2 * DAY,
        oldest: T0,
        groupchat: false,
    });
    let p = page(&first);
    assert_eq!(
        (p.start, p.end),
        (Some(T0 - 2 * DAY), Some(T0 - DAY)),
        "окно режется по gap_fill_step_days, первым идёт дальний сегмент"
    );
    assert!(
        !p.no_with_filter,
        "личный архив при expand фильтруется по собеседнику — иначе чужие \
         реплики влезут в разговор"
    );

    let second = eng.on_finished(&alice, true, None, None, 0);
    let p = page(&second);
    assert_eq!(
        (p.start, p.end),
        (Some(T0 - DAY), Some(T0)),
        "второй сегмент обязан примыкать к верхней границе окна, без дыры \
         между сегментами"
    );
    assert!(!p.groupchat, "личный архив собеседника — не комната");
}

#[test]
fn t_exhausted_flag_lives_until_the_conversation_is_reopened() {
    let mut eng = engine();
    let alice = jid("alice@example.org");
    eng.handle_command(MamUserCmd::Latest {
        jid: alice.clone(),
        until: None,
        groupchat: false,
    });
    eng.on_finished(&alice, true, None, None, 0);
    assert!(eng.is_exhausted("alice@example.org"));

    eng.clear_jid_state("alice@example.org/phone");
    assert!(
        !eng.is_exhausted("alice@example.org"),
        "после /close при повторном открытии обязан уйти свежий Latest, а не \
         «архив исчерпан»"
    );
    assert!(!eng.has_session("alice@example.org"));
}

// ---------------------------------------------------------------------------
// Нестабильная выкладка (XEP-0313 §4.2)
// ---------------------------------------------------------------------------

#[test]
fn t_fin_page_reports_an_unstable_result_set() {
    let page = mam_fin_page(&fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='true' stable='false'/>"#,
    ))
    .expect("это <fin/> архива");
    assert!(page.complete, "`complete` и `stable` — независимые атрибуты");
    assert!(
        !page.stable,
        "`stable='false'` — сервер предупреждает, что результаты могут измениться"
    );

    // §4.2: стабильные данные сервер обязан пометить `stable='true'` либо не
    // пометить вовсе. Отсутствие атрибута — не «нестабильно».
    for xml in [
        r#"<fin xmlns='urn:xmpp:mam:2' complete='true' stable='true'/>"#,
        r#"<fin xmlns='urn:xmpp:mam:2' complete='true'/>"#,
    ] {
        let p = mam_fin_page(&fin(xml)).expect("разобрано");
        assert!(p.stable, "стабильность по умолчанию не ломается: {xml}");
    }
}

#[test]
fn t_unstable_replay_is_not_reported_as_a_walked_archive() {
    let mut eng = engine();
    let room = jid("room@conference.test");
    eng.handle_command(MamUserCmd::SyncAll {
        jid: room.clone(),
        groupchat: true,
    });
    eng.mark_unstable(&room);
    let done = eng.on_finished(&room, true, None, None, 0);

    assert!(is_session_done(&done), "сервер ответил — сессия кончается");
    assert!(
        statuses(&done)
            .iter()
            .any(|s| s.to_lowercase().contains("нестабильн")),
        "предупреждение обязано дойти до пользователя: {:?}",
        statuses(&done)
    );
    assert!(
        !eng.is_exhausted("room@conference.test"),
        "XEP-0313 §4.2: «A client SHOULD NOT cache unstable results long-term \
         without later confirming» — а `exhausted` запретил бы переспрос до \
         самого перезапуска"
    );
}

#[test]
fn t_unstable_page_does_not_stop_the_paging() {
    let mut eng = engine();
    let alice = jid("alice@example.org");
    eng.handle_command(MamUserCmd::SyncAll {
        jid: alice.clone(),
        groupchat: false,
    });
    eng.mark_unstable(&alice);
    // backward-курсор приезжает в `<first/>`, а не в `<after/>` — им и уходит
    // следующая страница назад (XEP-0059 §2.3).
    let next = eng.on_finished(&alice, false, None, Some("uid-100".into()), 0);
    let p = page(&next);
    assert_eq!(
        p.before.as_deref(),
        Some("uid-100"),
        "нестабильность — не отказ: страницу за курсором просить всё равно надо, \
         иначе предупреждение превратилось бы в потерянный архив"
    );
    assert!(!is_session_done(&next));
}

// ---------------------------------------------------------------------------
// Идентификатор запроса (XEP-0313 §4, §4.2)
// ---------------------------------------------------------------------------

#[test]
fn t_query_identifies_itself_with_a_queryid() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.queryid = Some("mam-7");
    assert_eq!(
        payload(&q).attr("queryid"),
        Some("mam-7"),
        "XEP-0313 §4: `queryid` позволяет сопоставить выкладку с запросом, а §4.2 \
         обязывает сервер повторить его в каждом `<result/>`"
    );
}

#[test]
fn t_query_without_a_queryid_sends_no_empty_attribute() {
    let target = jid("alice@example.org");
    assert_eq!(
        payload(&query(&target)).attr("queryid"),
        None,
        "`queryid` необязателен: без него атрибута быть не должно — пустой он в \
         «запрос без идентификатора» не превращается"
    );
}

#[test]
fn t_queryid_is_escaped_like_every_other_foreign_token() {
    let target = jid("alice@example.org");
    let mut q = query(&target);
    q.queryid = Some("a&b<c>d");
    let built: minidom::Element = mam_query_xml(&q)
        .parse()
        .expect("спецсимвол в идентификаторе не обязан ломать разбор станции");
    assert_eq!(built.attr("queryid"), Some("a&b<c>d"), "атрибут должен вернуться как есть");
}

#[test]
fn t_fin_page_keeps_the_queryid_the_server_echoed() {
    let echoed = mam_fin_page(&fin(
        r#"<fin xmlns='urn:xmpp:mam:2' queryid='f27' complete='true'/>"#,
    ))
    .expect("это <fin/> архива");
    assert_eq!(
        echoed.queryid.as_deref(),
        Some("f27"),
        "по нему и сверяем, чья это выкладка"
    );

    // §4 появления queryid в `<fin/>` не требует (MUST на него только у
    // `<result/>`, §5), поэтому отсутствие — не несовпадение.
    let silent = mam_fin_page(&fin(
        r#"<fin xmlns='urn:xmpp:mam:2' complete='true'/>"#,
    ))
    .expect("<fin/> без queryid остаётся <fin/>");
    assert_eq!(silent.queryid, None, "пустой строки вместо отсутствующего атрибута быть не должно");
}
