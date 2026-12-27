//! Машина исходящей передачи по IBB (XEP-0047) — без транспорта.
//!
//! `ibb_route` возвращает станции и события, поэтому её видно из теста: прежнее
//! размещение внутри цикла приёма делало машину непроверяемой, чем она и
//! воспользовалась, потеряв ответы об ошибках.

use std::collections::VecDeque;
use std::str::FromStr;

use xmpp_parsers::{iq::Iq, jid::Jid};

use crate::xmpp::ibb_route;
use crate::xep_0363::{ibb_start, FtEvent, FtState, IBB_RECOMMENDED_BLOCK_SIZE};

/// Разобрать станцию так, как её разбирает поток.
fn iq(xml: &str) -> Iq {
    let elem: minidom::Element = xml.parse().expect("станция корректна");
    Iq::try_from(elem).expect("Iq разбирается")
}

/// Подтверждение на наш IQ с данным `id`.
fn result(id: &str) -> Iq {
    iq(&format!(
        "<iq type='result' id='{id}' to='me@example.org/tui' xmlns='jabber:client'/>"
    ))
}

/// `<iq type='error'/>` с указанным условием (RFC 6120 §8.3.3).
fn error(id: &str, condition: &str) -> Iq {
    iq(&format!(
        "<iq type='error' id='{id}' to='me@example.org/tui' xmlns='jabber:client'>\
         <error type='cancel'><{condition} xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>\
         </error></iq>"
    ))
}

fn jid(s: &str) -> Jid {
    Jid::from_str(s).expect("jid корректен")
}

/// Открытая сессия на `sid`, данные которой режутся на `block_size` чанков.
fn open_pending(ft: &mut FtState, sid: &str, data: &[u8], block_size: u16) {
    let id = format!("ibb-open-{sid}");
    ft.pending_ibb_opens.insert(
        id,
        crate::xep_0363::PendingIbbOpen {
            peer: jid("friend@example.org"),
            data: data.to_vec(),
            filename: "note.txt".into(),
            block_size,
            sid: sid.to_string(),
        },
    );
}

fn started_sessions(ft: &FtState) -> Vec<String> {
    ft.outgoing_ibb.keys().cloned().collect()
}

// --- Характеризация: машина остаётся прежней по успешному пути -------------

#[test]
fn t_open_confirmation_starts_the_stream_at_chunk_zero() {
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abcdefghij", 4);

    let step = ibb_route(&result("ibb-open-ibb-3"), &mut ft).expect("id наш");

    assert_eq!(step.out.len(), 1, "подтверждение открывает ровно один чанк");
    assert_eq!(step.out[0].id, "ibb-data-ibb-3-0");
    assert_eq!(step.out[0].sid, "ibb-3");
    assert_eq!(step.out[0].to, jid("friend@example.org"));
    let payload = &step.out[0].payload;
    assert_eq!(payload.name(), "data", "открывать передачу должен <data/>");
    assert_eq!(payload.attr("seq"), Some("0"));
    assert_eq!(payload.attr("sid"), Some("ibb-3"));
    assert_eq!(ft.outgoing_ibb["ibb-3"].next_seq, 1, "счётчик опережает отправленное");
    assert!(ft.pending_ibb_opens.is_empty(), "pending open израсходован");
}

#[test]
fn t_the_machine_stays_stop_and_wait_though_xep_0047_allows_a_window() {
    // XEP-0047 §5 прямо разрешает не ждать подтверждений, так что соблазн
    // поставить здесь окно велик. Мера (Ш29, стенд run-p29-win): окно в восемь
    // станций дало 5.102 с против 0.937 с на тех же 4 MiB — каждые ~20 станций
    // в приходе у пира вставало по 76-82 мС простоя. Причина — MSS loopback в
    // 64 KiB, из-за которого блок 5.5 KiB остаётся для петля Нагла «малым»
    // сегментом; расчёт и следы — на `ibb_advance`. Этот тест и есть страховка
    // от «улучшения», которое выглядит по учебнику, а мерится только на ноге с
    // другим MSS.
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"0123456789012345678901234567890123456789", 4);

    let step = ibb_route(&result("ibb-open-ibb-3"), &mut ft).unwrap();
    assert_eq!(step.out.len(), 1, "на подтверждении open — ровно один блок");
    assert_eq!(step.out[0].id, "ibb-data-ibb-3-0");

    let step = ibb_route(&result("ibb-data-ibb-3-0"), &mut ft).unwrap();
    assert_eq!(step.out.len(), 1, "одно подтверждение — один блок, не пачка");
    assert_eq!(step.out[0].id, "ibb-data-ibb-3-1");
    assert_eq!(ft.outgoing_ibb["ibb-3"].next_seq, 2, "окна нет: в полёте одна станция");
}

#[test]
fn t_every_confirmation_pushes_the_next_chunk_and_the_last_one_closes() {
    // 10 байт по 4 → три чанка.
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abcdefghij", 4);
    let mut ids: Vec<String> = ibb_route(&result("ibb-open-ibb-3"), &mut ft)
        .unwrap()
        .out
        .into_iter()
        .map(|o| o.id)
        .collect();

    loop {
        let last = ids.last().cloned().expect("чанки начались");
        if last.starts_with("ibb-close-") {
            break;
        }
        let step = ibb_route(&result(&last), &mut ft).expect("id наш");
        assert!(step.events.is_empty(), "в середине потока показывать нечего");
        let produced: Vec<String> = step.out.into_iter().map(|o| o.id).collect();
        if produced.is_empty() {
            break;
        }
        ids.extend(produced);
    }

    assert_eq!(
        ids,
        vec![
            "ibb-data-ibb-3-0",
            "ibb-data-ibb-3-1",
            "ibb-data-ibb-3-2",
            "ibb-close-ibb-3",
        ],
        "чанки идут по порядку и заканчиваются close"
    );
    assert_eq!(
        started_sessions(&ft),
        vec!["ibb-3".to_string()],
        "пока close не подтверждён, сессия жива — рапортовать о готовности рано"
    );

    let step = ibb_route(&result("ibb-close-ibb-3"), &mut ft).expect("id наш");
    assert!(
        matches!(&step.events[..], [FtEvent::IbbSent { .. }]),
        "готовность передачи пользователь обязан увидеть: {:?}",
        step.events
    );
    assert!(started_sessions(&ft).is_empty(), "после подтверждения close сессии не остаётся");
}

#[test]
fn t_close_confirmation_reports_the_transfer_done() {
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abc", 4096);
    ibb_route(&result("ibb-open-ibb-3"), &mut ft).unwrap();
    ibb_route(&result("ibb-data-ibb-3-0"), &mut ft).unwrap();

    let step = ibb_route(&result("ibb-close-ibb-3"), &mut ft).expect("id наш");

    assert!(step.out.is_empty(), "после close слать нечего");
    assert!(
        matches!(&step.events[..], [FtEvent::IbbSent { sid, peer }]
            if sid == "ibb-3" && *peer == jid("friend@example.org")),
        "готовность передачи пользователь обязан увидеть: {:?}",
        step.events
    );
}

#[test]
fn t_a_foreign_iq_id_is_left_to_the_general_code() {
    let mut ft = FtState::new();
    for id in ["upload-1", "disco-upload-2", "disco-items-3", "bookmarks-4", "roster-5"] {
        assert!(
            ibb_route(&result(id), &mut ft).is_none(),
            "{id} — не IBB, машина его не съедает"
        );
    }
}

#[test]
fn t_every_emitted_id_round_trips_back_through_the_router() {
    // sid сам содержит дефис — разбор id не должен на этом спотыкаться.
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-10", b"0123456789abcdef", 4);
    let mut queue: VecDeque<String> = ibb_route(&result("ibb-open-ibb-10"), &mut ft)
        .unwrap()
        .out
        .into_iter()
        .map(|o| o.id)
        .collect();

    let mut seen = 0;
    // Очередь по порядку: поток станций упорядочен, и собеседник подтверждает
    // `<data/>` в том же порядке, в каком получил. Снимать с конца (LIFO) —
    // значит проверять машину на проводе, которого не бывает.
    while let Some(id) = queue.pop_front() {
        seen += 1;
        assert!(seen < 50, "тупик: id плодит сам себя");
        let step = ibb_route(&result(&id), &mut ft);
        let step = step.unwrap_or_else(|| panic!("{id} не узнался машиной"));
        queue.extend(step.out.into_iter().map(|o| o.id));
    }
    assert_eq!(seen, 5, "4 чанка + close");
}

// --- «Открыто» значит «собеседник согласился» ------------------------------

#[test]
fn t_the_opened_message_waits_for_the_peers_answer() {
    // Отправленный `<open/>` — ещё не открытая сессия: собеседник может
    // ответить ошибкой (XEP-0047 §5). Рапортовать об открытии надо по
    // подтверждению, иначе первая строка передачи — ложь.
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abcdefghij", 4096);

    let step = ibb_route(&result("ibb-open-ibb-3"), &mut ft).unwrap();

    assert!(
        matches!(
            &step.events[..],
            [FtEvent::IbbSessionOpened { sid, from, block_size }]
                if sid == "ibb-3" && *from == jid("friend@example.org") && *block_size == 4096
        ),
        "открытие подтверждается ровно один раз и по делу: {:?}",
        step.events
    );
}

#[test]
fn t_opened_is_announced_only_by_the_router() {
    // «session opened» из места, где ответ собеседника ещё не виден, — это и
    // была исходная жалоба: весёлая строка, а следом тишина.
    let mod_src = std::fs::read_to_string("src/xmpp/mod.rs").expect("источник читается");
    let (before_router, after_router) = mod_src
        .split_once("pub(crate) fn ibb_route")
        .expect("машина на месте");
    assert!(
        !before_router.contains("FtEvent::IbbSessionOpened {"),
        "до машины id ещё не подтверждён — возвещать об открытии неоткуда"
    );
    assert_eq!(
        after_router.matches("FtEvent::IbbSessionOpened {").count(),
        1,
        "открытие возвещается ровно один раз — по подтверждению"
    );
}


#[test]
fn t_a_rejected_open_tells_the_user_why() {
    // Собеседник отказал на `<open/>` (XEP-0047 §5 требует `<error/>`). Молчать
    // здесь — значит оставить пользователя с «session opened» и пустотой следом.
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abcdefghij", 4);

    let step = ibb_route(&error("ibb-open-ibb-3", "service-unavailable"), &mut ft)
        .expect("отказ на наш open — дело машины");

    assert!(step.out.is_empty(), "отказанную сессию нечем продолжать");
    assert!(ft.pending_ibb_opens.is_empty(), "pending open снят");
    let [FtEvent::IbbSessionFailed { sid, error }] = &step.events[..] else {
        panic!("отказ обязан дойти до пользователя: {:?}", step.events);
    };
    assert_eq!(sid, "ibb-3");
    assert!(
        error.contains("service-unavailable"),
        "причину отказа надо назвать, а не прятать: {error}"
    );
}

#[test]
fn t_a_rejected_chunk_fails_and_frees_the_session() {
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abcdefghij", 4);
    ibb_route(&result("ibb-open-ibb-3"), &mut ft).unwrap();

    let step = ibb_route(&error("ibb-data-ibb-3-0", "not-acceptable"), &mut ft)
        .expect("отказ на чанк — дело машины");

    let [FtEvent::IbbSessionFailed { sid, error }] = &step.events[..] else {
        panic!("отказ обязан дойти до пользователя: {:?}", step.events);
    };
    assert_eq!(sid, "ibb-3");
    assert!(error.contains("not-acceptable"), "{error}");
    assert!(
        started_sessions(&ft).is_empty(),
        "сессия обязана быть освобождена, иначе повторная передача не стартует"
    );

    // Позднее подтверждение (или эхо того, что мы в отказе так и не успели
    // отправить) не должно ни воскрешать сессию, что-то слать, ни рапортовать
    // о готовности.
    let step = ibb_route(&result("ibb-data-ibb-3-1"), &mut ft).expect("id всё ещё IBB");
    assert!(
        step.out.is_empty() && step.events.is_empty(),
        "сессии нет — ack уходит в пустоту: {:?}",
        step.events
    );
}

#[test]
fn t_a_rejected_close_is_reported_too() {
    let mut ft = FtState::new();
    open_pending(&mut ft, "ibb-3", b"abc", 4096);
    ibb_route(&result("ibb-open-ibb-3"), &mut ft).unwrap();
    ibb_route(&result("ibb-data-ibb-3-0"), &mut ft).unwrap();

    let step = ibb_route(&error("ibb-close-ibb-3", "item-not-found"), &mut ft)
        .expect("отказ на close — дело машины");

    assert!(
        matches!(&step.events[..], [FtEvent::IbbSessionFailed { .. }]),
        "отказ на close — не успех передачи: {:?}",
        step.events
    );
    assert!(started_sessions(&ft).is_empty(), "сессия освобождена");
}

// --- Поиск HTTP Upload-компонента (XEP-0363 §3) ---------------------------

use crate::xep_0363::upload_candidates;

/// Ответ сервера на disco#items — как он приходит на провод.
fn items(query: &str) -> minidom::Element {
    format!(
        "<query xmlns='http://jabber.org/protocol/disco#items'>{query}</query>"
    )
    .parse()
    .expect("disco#items корректен")
}

fn strs(js: &[Jid]) -> Vec<String> {
    js.iter().map(|j| j.to_string()).collect()
}

#[test]
fn t_an_upload_item_without_category_is_still_a_candidate() {
    // Дословная форма из XEP-0363 §3, пример «Server replies to service
    // discovery request»: `<item jid='upload.montague.tld' name='HTTP File
    // Upload' />`. category/type там НЕТ — identity 'store'/'file' живёт в
    // disco#info (пример «Upload service replies...», там же и feature
    // urn:xmpp:http:upload:0). Требовать identity в элементе disco#items —
    // значит не увидеть компонент ни у Metronome/Prosody (mod_http_upload
    // отвечает только на disco#info и в items себя не пишет), ни у ejabberd
    // (mod_disco отдаёт sub-host одним `jid`). Отсюда и «discovery failed»
    // там, где другие клиенты молча передают.
    let q = items(
        "<item jid='upload.montague.tld' name='HTTP File Upload'/>\
         <item jid='conference.montague.tld' name='Chatroom Service'/>",
    );

    let cands = upload_candidates(&q, "montague.tld");

    assert_eq!(
        cands.first().map(|j| j.to_string()),
        Some("upload.montague.tld".to_string()),
        "кандидаты: {:?}",
        strs(&cands)
    );
}

#[test]
fn t_an_item_with_nothing_but_a_jid_is_a_candidate() {
    // Форма ejabberd: mod_disco отдаёт sub-hostы как
    // `#disco_item{jid = jid:make(Domain)}` — ни name, ни category.
    let q = items("<item jid='upload.example.org'/><item jid='muc.example.org'/>");

    let cands = upload_candidates(&q, "example.org");

    assert_eq!(
        cands.first().map(|j| j.to_string()),
        Some("upload.example.org".to_string()),
        "кандидаты: {:?}",
        strs(&cands)
    );
}

#[test]
fn t_a_component_the_server_never_lists_is_still_probed_by_convention() {
    // Metronome/Prosody вообще не добавляют upload-компонент в disco#items
    // сервера, а XEP-0363 §3 говорит лишь «A user's server SHOULD include any
    // known entities ... into its service discovery items». Значит список
    // может быть пуст по существу, и единственный способ найти компонент —
    // попробовать типовые имена (так же поступает Conversations).
    let q = items("<item jid='conference.example.org' name='Chatrooms'/>");

    let cands = upload_candidates(&q, "example.org");

    assert!(
        cands.iter().any(|j| j.to_string() == "upload.example.org"),
        "типовое имя обязано пробоваться: {:?}",
        strs(&cands)
    );
    assert!(
        cands.iter().any(|j| j.to_string() == "file.upload.example.org"),
        "вторая типовая форма тоже: {:?}",
        strs(&cands)
    );
}

#[test]
fn t_a_declared_store_file_component_wins_the_queue() {
    // Если сервер всё-таки следует XEP-0363 §3 буквально и помечает item
    // как store/file, он обязан идти первым — зондировать его выгоднее всего.
    let q = items(
        "<item jid='muc.example.org'/>\
         <item jid='files.example.org' category='store' type='file'/>\
         <item jid='upload.example.org'/>",
    );

    let cands = upload_candidates(&q, "example.org");

    assert_eq!(
        cands.first().map(|j| j.to_string()),
        Some("files.example.org".to_string()),
        "кандидаты: {:?}",
        strs(&cands)
    );
}

#[test]
fn t_our_own_server_is_never_a_candidate() {
    let q = items("<item jid='example.org'/><item jid='upload.example.org'/>");

    let cands = upload_candidates(&q, "example.org");

    assert!(
        !strs(&cands).contains(&"example.org".to_string()),
        "спрашивать disco#info у собственного сервера бессмысленно: {:?}",
        strs(&cands)
    );
}

#[test]
fn t_the_number_of_probes_stays_within_the_xep_0030_budget() {
    // XEP-0030 §6.2: «the requesting application SHOULD NOT send follow-up
    // requests to all items associated with an entity if the list of such
    // items is long». Сервер может вывалить пару десятков комнат — зонды по
    // каждой недопустимы, берём ограниченный список правдоподобных.
    let mut many = String::new();
    for n in 0..40 {
        many.push_str(&format!("<item jid='room{n}@conference.example.org'/>"));
    }
    many.push_str("<item jid='upload.example.org'/>");

    let cands = upload_candidates(&items(&many), "example.org");

    assert!(
        cands.len() <= 8,
        "слишком много disco#info-зондов ({}): {:?}",
        cands.len(),
        strs(&cands)
    );
    assert_eq!(
        cands.first().map(|j| j.to_string()),
        Some("upload.example.org".to_string()),
        "правдоподобное имя обязано перебить случайные: {:?}",
        strs(&cands)
    );
}

// --- Машина discovery: disco#items → зонды → подтверждённый сервис ---------

use crate::xmpp::{iq_route, upload_route, upload_server, IqRoute};

const SERVER: &str = "montague.tld";

/// iq-result с произвольной нагрузкой.
fn answer(id: &str, payload: &str) -> Iq {
    iq(&format!(
        "<iq type='result' id='{id}' to='me@example.org/tui' xmlns='jabber:client'>{payload}</iq>"
    ))
}

/// Ответ на наш disco#items.
fn items_answer(id: &str, inner: &str) -> Iq {
    answer(
        id,
        &format!("<query xmlns='http://jabber.org/protocol/disco#items'>{inner}</query>"),
    )
}

/// Ответ на наш disco#info.
fn info_answer(id: &str, inner: &str) -> Iq {
    answer(
        id,
        &format!("<query xmlns='http://jabber.org/protocol/disco#info'>{inner}</query>"),
    )
}

/// XEP-0363 §3, пример «Upload service replies to service discovery request
/// and reports a maximum file size of 5MiB» — дословно, включая XEP-0128-форму.
const UPLOAD_INFO: &str = "<identity category='store' type='file' name='HTTP File Upload'/>\
     <feature var='urn:xmpp:http:upload:0'/>\
     <x type='result' xmlns='jabber:x:data'>\
     <field var='FORM_TYPE' type='hidden'><value>urn:xmpp:http:upload:0</value></field>\
     <field var='max-file-size'><value>5242880</value></field></x>";

/// Список из XEP-0363 §3 (пример «Server replies to service discovery
/// request») — два кандидата без identity.
const TWO_CANDIDATES: &str = "<item jid='upload.montague.tld' name='HTTP File Upload'/>\
      <item jid='file.upload.montague.tld'/>";

#[test]
fn t_a_listing_without_identity_is_still_probed() {
    let mut ft = FtState::new();

    let step = upload_route(&items_answer("disco-items-1", TWO_CANDIDATES), &mut ft, SERVER)
        .expect("disco#items — дело машины discovery");

    assert!(
        !step.out.is_empty(),
        "сервер перечислил кандидатов — их надо зондировать, а не объявлять, \
         что компонента нет"
    );
    assert_eq!(step.out[0].to, jid("upload.montague.tld"));
    assert!(
        step.events.is_empty(),
        "пока нечем хвастаться: {:?}",
        step.events
    );
    assert!(
        ft.upload_probes.contains_key(&step.out[0].id),
        "ответ на зонд обязан узнаваться: {:?}",
        step.out
    );
    assert!(
        ft.upload_service.is_none(),
        "список — ещё не сервис: спрашивать слот у неподтверждённого jid рано"
    );
}

#[test]
fn t_the_service_is_adopted_when_it_advertises_the_feature() {
    // XEP-0363 §3: «An entity advertises support for this protocol by
    // including the "urn:xmpp:http:upload:0" in its service discovery
    // information features». Это единственное нормативное место, где
    // определяется, что такое upload-сервис.
    let mut ft = FtState::new();
    let probe = upload_route(&items_answer("disco-items-1", TWO_CANDIDATES), &mut ft, SERVER)
        .unwrap()
        .out
        .remove(0);

    let step = upload_route(&info_answer(&probe.id, UPLOAD_INFO), &mut ft, SERVER)
        .expect("disco#info — дело машины");

    let [FtEvent::UploadServiceDiscovered { service, max_file_size }] = &step.events[..] else {
        panic!("успех надо назвать словами: {:?}", step.events);
    };
    assert_eq!(service, "upload.montague.tld", "называть надо именно подтверждённый jid");
    assert_eq!(*max_file_size, Some(5_242_880), "лимит из XEP-0128-формы");
    assert_eq!(ft.upload_service.as_deref(), Some("upload.montague.tld"));
    assert!(!ft.discovery_in_flight, "поиск завершён");
    assert!(ft.upload_probes.is_empty(), "оставшиеся зонды не нужны");
}

#[test]
fn t_a_candidate_without_the_feature_is_dropped_without_a_fuss() {
    let mut ft = FtState::new();
    let probes = upload_route(&items_answer("disco-items-1", TWO_CANDIDATES), &mut ft, SERVER)
        .unwrap()
        .out;
    assert!(probes.len() >= 2, "нужно куда отступать, а тест вернул {probes:?}");

    let step = upload_route(
        &info_answer(&probes[0].id, "<identity category='conference' type='text'/>"),
        &mut ft,
        SERVER,
    )
    .expect("disco#info — дело машины");

    assert!(
        step.events.is_empty(),
        "один неподходящий кандидат — не повод сообщать о неудаче: {:?}",
        step.events
    );
    assert!(ft.upload_service.is_none(), "не подтверждён — не принят");
    assert!(ft.discovery_in_flight, "поиск продолжается");
    assert!(!ft.upload_probes.is_empty(), "остальные кандидаты живы");
}

#[test]
fn t_exhausting_the_candidates_says_who_was_asked() {
    let mut ft = FtState::new();
    let probes = upload_route(&items_answer("disco-items-1", TWO_CANDIDATES), &mut ft, SERVER)
        .unwrap()
        .out;

    let mut last = Vec::new();
    for probe in probes {
        last = upload_route(
            &info_answer(&probe.id, "<identity category='conference' type='text'/>"),
            &mut ft,
            SERVER,
        )
        .unwrap()
        .events;
    }

    let [FtEvent::UploadServiceDiscoveryFailed { error }] = &last[..] else {
        panic!("когда кандидаты кончились, пользователь обязан узнать почему: {last:?}");
    };
    assert!(
        error.contains("upload.montague.tld"),
        "надо перечислить, у кого спрашивали: {error}"
    );
    assert!(
        error.contains("[account.upload].service"),
        "исчерпав кандидатов, надо подсказать выход: {error}"
    );
    assert!(!ft.discovery_in_flight, "поиск завершён");
}

#[test]
fn t_an_error_from_one_candidate_does_not_end_the_search() {
    // Отказ одного кандидата (незарегистрированный хост, отказ в доступе) —
    // не неудача поиска: прежняя машина на этом молча всё и обрывала.
    let mut ft = FtState::new();
    let probes = upload_route(&items_answer("disco-items-1", TWO_CANDIDATES), &mut ft, SERVER)
        .unwrap()
        .out;

    let step = upload_route(&error(&probes[0].id, "service-unavailable"), &mut ft, SERVER)
        .expect("отказ на зонд — дело машины");

    assert!(step.events.is_empty(), "рано отчаиваться: {:?}", step.events);
    assert!(ft.discovery_in_flight, "остальные кандидаты ещё не спросили");
    assert!(!ft.upload_probes.is_empty(), "оставшиеся зонды живы");
}

#[test]
fn t_a_refused_listing_falls_back_to_the_conventional_names() {
    // Prosody (`mod_http_file_share`) не обслуживает disco#items голого домена
    // и отвечает `service-unavailable` — компонент при этом живёт на
    // `upload.<домен>` и ждёт disco#info. Прежняя машина на этом отказе
    // объявляла неудачу, `discovery_in_flight` залипал, и `/upload` висел на
    // «Requesting upload slot…» без единой внятной причины (P3 на Prosody,
    // 2026-12-23).
    let mut ft = FtState::new();

    let step = upload_route(&error("disco-items-1", "service-unavailable"), &mut ft, SERVER)
        .expect("отказ на disco#items — всё ещё дело машины");

    assert!(
        step.events.is_empty(),
        "сдаваться рано: типовые имена ещё не спросили — {:?}",
        step.events
    );
    assert!(ft.discovery_in_flight, "поиск перешёл к зондам");
    let asked: Vec<String> = step.out.iter().map(|p| p.to.to_string()).collect();
    assert!(
        asked.iter().any(|j| j == "upload.montague.tld"),
        "типовые имена обязаны быть спрошены: {asked:?}"
    );

    // Вот теперь, когда и типовые имена отказали, неудача названа словами.
    let mut last = Vec::new();
    for probe in step.out {
        last = upload_route(&error(&probe.id, "service-unavailable"), &mut ft, SERVER)
            .expect("отказ на зонд — дело машины")
            .events;
    }

    let [FtEvent::UploadServiceDiscoveryFailed { error }] = &last[..] else {
        panic!("исчерпав кандидатов, надо назвать причину: {last:?}");
    };
    assert!(error.contains("service-unavailable"), "{error}");
    assert!(error.contains("[account.upload].service"), "{error}");
    assert!(!ft.discovery_in_flight, "запрос закрыт, повтор возможен");
}

#[test]
fn t_an_empty_listing_still_asks_the_conventional_names() {
    // Metronome (mod_http_upload.lua) компонент в disco#items не перечисляет
    // вовсе, ejabberd (mod_disco.erl) отдаёт sub-host одним jid'ом без name.
    // Значит пустой список — не приговор, а повод спросить дефолтные имена.
    let mut ft = FtState::new();

    let step = upload_route(&items_answer("disco-items-1", ""), &mut ft, SERVER)
        .expect("пустой список — всё ещё ответ машины");

    assert!(
        step.events.is_empty(),
        "на пустом списке сетовать рановато: {:?}",
        step.events
    );
    assert_eq!(
        step.out.iter().map(|p| p.to.to_string()).collect::<Vec<String>>(),
        ["upload.montague.tld", "file.upload.montague.tld"],
        "сервер ничего не перечислил — так хоть по конвенции спросим"
    );
    assert!(ft.discovery_in_flight, "зонды ещё в полёте");
}

#[test]
fn t_a_foreign_iq_id_is_left_to_the_general_upload_code() {
    let mut ft = FtState::new();
    for id in ["upload-1", "mam-2", "bookmarks-3", "ibb-open-ibb-3"] {
        assert!(
            upload_route(&result(id), &mut ft, SERVER).is_none(),
            "{id} — не discovery, машину это не касается"
        );
    }
}

#[test]
fn t_the_receive_loop_asks_the_machine_rather_than_judging_items_itself() {
    // Прежний цикл приёма сам выискивал в disco#items элемент со
    // store/file — а у `<item/>` их не бывает (XEP-0363 §3), отсюда и
    // «upload service discovery failed» на полностью исправном сервере.
    let mod_src = std::fs::read_to_string("src/xmpp/mod.rs").expect("источник читается");
    assert!(
        !mod_src.contains("is_store_file_component"),
        "о компоненте по `<item/>` судить нечем — пусть решает машина discovery"
    );
    let (before_machine, _) = mod_src
        .split_once("pub(crate) fn upload_route")
        .expect("машина на месте");
    assert!(
        before_machine.contains("upload_route(&other"),
        "цикл приёма обязан отдавать ответы discovery машине"
    );
}

#[test]
fn t_the_component_is_asked_of_the_domain_not_the_account_jid() {
    // XEP-0363 §3, пример «Client sends service discovery request to
    // server»: от romeo@montague.tld/garden запрос идёт на montague.tld.
    // На bare JID аккаунта сервер ответил бы своими пользовательскими
    // items, и компонента мы бы никогда не увидели.
    assert_eq!(upload_server("romeo@montague.tld/garden"), "montague.tld");
    assert_eq!(upload_server("romeo@montague.tld"), "montague.tld");
    assert_eq!(upload_server(""), "", "пока аккаунт не связан — спрашивать не у кого");
}

// --- Пуск IBB: решает `[account.upload]`, а не тот, кто послал команду ------

fn ibb_cfg(enabled: bool, block: u16, max: u64) -> crate::config::UploadConfig {
    crate::config::UploadConfig {
        ibb_enabled: enabled,
        ibb_block_size: block,
        ibb_max_size: max,
        ..Default::default()
    }
}

#[test]
fn t_the_block_size_comes_from_the_config() {
    let start = ibb_start(&ibb_cfg(true, 8192, 0), 5).expect("конфиг не мешает");
    assert_eq!(
        start.block_size, 8192,
        "`ibb_block_size` обязан значить ровно то, что написано"
    );
}

#[test]
fn t_a_zero_block_size_falls_back_to_the_recommended_one() {
    // Нулевой блок — не блок: `chunk_data` зовёт `chunks(0)`, что в Rust
    // паникует. `ibb_block_size = 0` напишет человек, не поверивший, что
    // ключ обязателен; падать из-за этого нельзя.
    let start = ibb_start(&ibb_cfg(true, 0, 0), 5).expect("нулевой блок — не повод отказать");
    assert_eq!(start.block_size, IBB_RECOMMENDED_BLOCK_SIZE);
}

#[test]
fn t_the_size_limit_is_the_configured_one() {
    let err = ibb_start(&ibb_cfg(true, 4096, 1024), 2048).expect_err("2 KiB поверх 1 KiB");
    assert!(
        err.contains("[account.upload].ibb_max_size"),
        "отказ обязан называть ключ, а не абстрактное «too large»: {err}"
    );
    assert!(
        err.contains("2048") && err.contains("1024"),
        "без чисел лимит не понять: {err}"
    );
    // Граница включительно — ещё не превышение.
    assert!(ibb_start(&ibb_cfg(true, 4096, 1024), 1024).is_ok());
    // 0 в конфиге значит «без лимита».
    assert!(ibb_start(&ibb_cfg(true, 4096, 0), u64::MAX).is_ok());
}

#[test]
fn t_a_disabled_ibb_says_which_key_to_open() {
    let err = ibb_start(&ibb_cfg(false, 4096, 0), 5).expect_err("выключено — отказ");
    assert!(
        err.contains("[account.upload].ibb_enabled"),
        "нужно назвать ключ, который надо включить: {err}"
    );
}

// --- Ш27: файл читает соединение, не GUI -----------------------------------

#[test]
fn t_the_gui_names_the_path_rather_than_holding_the_file() {
    // У MAM-страниц эта болезнь уже была (Ш23): шли со скоростью GUI-петли.
    // Файлы — тот же класс: GUI обязан назвать путь, а байты пусть считывает
    // соединение, отдельной задачей и асинхронно.
    let gui_src =
        std::fs::read_to_string("src/app/commands.rs").expect("источник читается");
    assert!(
        !gui_src.contains("std::fs::read(path"),
        "GUI снова читает файл руками — цикл отрисовки встанет на целом файле"
    );
    assert!(
        gui_src.contains("FtCommand::RequestSlotPath"),
        "/upload обязан слать путь, а не содержимое"
    );
    assert!(
        gui_src.contains("FtCommand::IbbSendPath"),
        "/ibb обязан слать путь, а не содержимое"
    );
    let mod_src = std::fs::read_to_string("src/xmpp/mod.rs").expect("источник читается");
    assert!(
        mod_src.contains("tokio::fs::File::open"),
        "движок обязан читать асинхронно, не удерживая воркер рантайма"
    );
    assert!(
        !mod_src.contains("std::fs::read("),
        "синхронного чтения файла в tokio-территории быть не должно"
    );
    assert!(
        mod_src.contains("cmd_tx.send(XmppCommand::FileTransfer(loaded))"),
        "загруженная команда обязана вернуться в ту же очередь, а не исполняться втихую"
    );
}

#[tokio::test]
async fn t_the_reader_refuses_to_bite_off_more_than_the_cap() {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-cap-").unwrap();
    let path = dir.path().join("grow.bin");
    std::fs::write(&path, vec![7u8; 4096]).expect("фикстуру пишем");
    // Потолок включительно — ещё не превышение.
    let ok = crate::xmpp::read_capped(&path, 4096, "[account.upload].max_size")
        .await
        .expect("ровно кап — не превышение");
    assert_eq!(ok.len(), 4096);
    // Перебор — отказ с именем ключа: без него отказ неотладчив.
    let err = crate::xmpp::read_capped(&path, 1024, "[account.upload].ibb_max_size")
        .await
        .expect_err("за кап пускать нельзя");
    assert!(err.contains("[account.upload].ibb_max_size"), "{err}");
    assert!(err.contains("1024"), "отказ обязан назвать кап: {err}");
    // Ноль в конфиге значит «без потолка».
    let free = crate::xmpp::read_capped(&path, 0, "max_size")
        .await
        .expect("нулевой кап — без лимита");
    assert_eq!(free.len(), 4096);
}

#[test]
fn t_the_ibb_branch_asks_the_config_rather_than_its_caller() {
    let mod_src = std::fs::read_to_string("src/xmpp/mod.rs").expect("источник читается");
    let (_, branch) = mod_src
        .split_once("FtCommand::IbbSend")
        .expect("ветка IBB на месте");
    let branch = branch
        .split_once("FtCommand::QueryStatus")
        .map(|(b, _)| b)
        .unwrap_or(branch);
    assert!(
        branch.contains("ibb_start(upload_config"),
        "ветка обязана спрашивать конфиг, а не полученный из UI размер блока"
    );
    assert!(
        !branch.contains("4096"),
        "цифра из прошлой жизни снова стала истиной в последней инстанции"
    );
}

// --- Роутер ответов: iq-error обязан доходить до машины ---------------------
//
// Prosody 13 на disco#items к домену отвечает `<iq type='error'>` с
// service-unavailable (items домена у неё отдаёт отдельный модуль). Цикл
// приёма брал id только у `Iq::Result`, поэтому отказ не попадал ни в одну
// ветку: поиск сервиса навечно оставался «в полёте», а `/upload` — висеть на
// «Requesting upload slot…» без единой строки в панели.

#[test]
fn отказ_сервера_на_disco_items_маршрутизируется_в_поиск_сервиса() {
    let station = error("disco-items-3", "service-unavailable");
    match iq_route(&station) {
        IqRoute::UploadDiscovery { id } => assert_eq!(id, "disco-items-3"),
        other => panic!(
            "отказ на disco#items обязан дойти до машины поиска, получено {other:?}"
        ),
    }
}

#[test]
fn отказ_сервера_на_запрос_слота_маршрутизируется_в_обработчик_слота() {
    let station = error("upload-0", "not-acceptable");
    match iq_route(&station) {
        IqRoute::UploadSlot { id } => assert_eq!(id, "upload-0"),
        other => panic!(
            "отказ по id upload-0 обязан дойти до обработчика слота, получено {other:?}"
        ),
    }
}

#[test]
fn отказ_кандидата_маршрутизируется_в_зонд() {
    let station = error("disco-upload-1", "service-unavailable");
    match iq_route(&station) {
        IqRoute::UploadProbe { id } => assert_eq!(id, "disco-upload-1"),
        other => panic!("отказ зонда обязан дойти до машины поиска, получено {other:?}"),
    }
}

#[test]
fn подтверждение_по_прежнему_маршрутизируется_как_ответ() {
    assert!(
        matches!(iq_route(&result("upload-0")), IqRoute::UploadSlot { .. }),
        "iq-result по id upload-0 — ответ на запрос слота"
    );
    assert!(
        matches!(
            iq_route(&items_answer("disco-items-1", TWO_CANDIDATES)),
            IqRoute::UploadDiscovery { .. }
        ),
        "iq-result на disco#items — ответ поиска"
    );
    assert!(
        matches!(
            iq_route(&info_answer("disco-upload-2", UPLOAD_INFO)),
            IqRoute::UploadProbe { .. }
        ),
        "iq-result на disco#info — ответ зонда"
    );
}

#[test]
fn чужие_id_и_исходящий_get_не_уходят_в_ветки_загрузки() {
    for id in ["bookmarks-1", "mam-prefs-2", "caps-3", ""] {
        assert!(
            matches!(iq_route(&error(id, "item-not-found")), IqRoute::Other),
            "чужой id {id:?} не должен попадать в ветки загрузки"
        );
    }
    let outgoing = iq(
        "<iq type='get' id='upload-9' to='upload.example.org' xmlns='jabber:client'>\
         <request xmlns='urn:xmpp:http:upload:0'/></iq>",
    );
    assert!(
        matches!(iq_route(&outgoing), IqRoute::Other),
        "исходящий iq-get — не ответ: роутер обязан его пропустить"
    );
}

// --- XEP-0065: машина S5B (входящие offers и disco-цепочка прокси) ---------

use crate::xmpp::s5b_route;
use crate::xep_0363::PendingS5bOffer;

const FRIEND: &str = "friend@example.org/tls";
const OUR_TO: &str = "me@example.org/tui";
const ONE_HOST: &str =
    "<streamhost jid='proxy65.montague.tld' host='192.0.2.7' port='5000'/>";

/// Входящий offer (мы Target) — форма, как её пишет slixmpp/Prosody.
fn s5b_offer(from: &str, to: &str, sid: &str, hosts: &str) -> Iq {
    iq(&format!(
        "<iq type='set' id='offer-1' from='{from}' to='{to}' xmlns='jabber:client'>\
         <query xmlns='http://jabber.org/protocol/bytestreams' sid='{sid}'>{hosts}</query></iq>"
    ))
}

fn route_offer(ft: &mut FtState, station: &Iq, accept: &str, trusted: bool) -> crate::xmpp::S5bStep {
    s5b_route(station, ft, "me@example.org", accept, trusted)
        .expect("offer обязан принадлежать машине")
}

#[test]
fn t_s5b_offers_obey_the_accept_policy() {
    let off = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "off",
        false,
    );
    assert!(off.recv.is_empty(), "по умолчанию входящие не принимаются");
    assert_eq!(off.reject[0].cond, "not-acceptable");
    //Prosody станции без `to` не доставляет:отказ без адреса — вежливое
    //молчание, которого заявитель не увидит никогда (П.33).
    assert_eq!(
        off.reject[0].to.as_ref().map(|j| j.to_string()).as_deref(),
        Some(FRIEND),
        "отказ обязан адресоваться заявителю"
    );

    let mut ft = FtState::new();
    let on = route_offer(
        &mut ft,
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "on",
        false,
    );
    assert!(on.reject.is_empty());
    let recv = &on.recv[0];
    assert_eq!(recv.sid, "sid-1");
    assert_eq!(
        recv.to, OUR_TO,
        "DST.ADDR хеширует `to` ровно так, как написал заявитель (§6.7)"
    );
    assert_eq!(recv.hosts.len(), 1);
    assert!(matches!(
        &on.events[0],
        FtEvent::S5bRecvStarted { sid, .. } if sid == "sid-1"
    ));

    // `to` — только тем, кому мы писали первыми.
    let stranger = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "to",
        false,
    );
    assert_eq!(stranger.reject[0].cond, "not-acceptable");
    let friend = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "to",
        true,
    );
    assert_eq!(friend.recv.len(), 1);

    // Явный список сверяется по bare и без учёта регистра.
    let listed = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "Other.Example, Friend@example.org",
        false,
    );
    assert_eq!(listed.recv.len(), 1);
    let unlisted = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-1", ONE_HOST),
        "other@example.org",
        false,
    );
    assert_eq!(unlisted.reject.len(), 1);
}

#[test]
fn t_a_malformed_offer_is_refused_as_bad_request() {
    let no_sid = iq(
        "<iq type='set' id='offer-2' from='friend@example.org/tls' to='me@example.org/tui' \
         xmlns='jabber:client'><query xmlns='http://jabber.org/protocol/bytestreams'>\
         <streamhost jid='proxy65.montague.tld' host='192.0.2.7' port='5000'/></query></iq>",
    );
    assert_eq!(
        route_offer(&mut FtState::new(), &no_sid, "on", false).reject[0].cond,
        "bad-request",
        "offer без sid — не оферта (§6.7.3)"
    );
    let no_hosts = s5b_offer(FRIEND, OUR_TO, "sid-3", "");
    assert_eq!(
        route_offer(&mut FtState::new(), &no_hosts, "on", false).reject[0].cond,
        "bad-request",
        "offer без streamhost некому доставить"
    );
}

#[test]
fn t_our_own_offer_returned_by_carbons_is_skipped_silently() {
    // Карбон нашей же исходящей оферты прилетает тем же query — отказывать
    // самому себе смешно, молчаливое проглатывание верно.
    let step = route_offer(
        &mut FtState::new(),
        &s5b_offer("me@example.org/tui", "friend@example.org", "sid-4", ONE_HOST),
        "on",
        true,
    );
    assert!(step.recv.is_empty() && step.reject.is_empty() && step.events.is_empty());
}

#[test]
fn t_a_duplicate_sid_is_refused_while_the_session_is_alive() {
    let _rx = crate::xmpp::s5b_session_register("sid-dup");
    let dup = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-dup", ONE_HOST),
        "on",
        true,
    );
    assert_eq!(
        dup.reject[0].cond, "not-acceptable",
        "две сессии с одним sid не различимы для прокси"
    );
    crate::xmpp::s5b_session_drop("sid-dup");
    let fresh = route_offer(
        &mut FtState::new(),
        &s5b_offer(FRIEND, OUR_TO, "sid-dup", ONE_HOST),
        "on",
        true,
    );
    assert_eq!(fresh.recv.len(), 1, "освободившийся sid снова жив");
}

fn pending_offer(ft: &mut FtState, id: &str, sid: &str, proxy_jid: &str) {
    ft.s5b_offers.insert(
        id.to_string(),
        PendingS5bOffer {
            sid: sid.to_string(),
            peer: jid("friend@example.org"),
            target_written: "friend@example.org".into(),
            filename: "note.txt".into(),
            proxy_jid: proxy_jid.to_string(),
            proxy_host: "192.0.2.7".into(),
            proxy_port: 5000,
        },
    );
}

#[test]
fn t_the_peers_answer_to_our_offer_drives_the_socket_task() {
    let mut ft = FtState::new();
    pending_offer(&mut ft, "s5bof-sid9", "sid9", "proxy65.montague.tld");
    let used = answer(
        "s5bof-sid9",
        "<query xmlns='http://jabber.org/protocol/bytestreams' sid='sid9'>\
         <streamhost-used jid='proxy65.montague.tld'/></query>",
    );
    let step = s5b_route(&used, &mut ft, "me@example.org", "off", false).expect("ответ на offer");
    assert_eq!(
        step.wake,
        vec![("sid9".to_string(), "proxy65.montague.tld".to_string())],
        "result пира означает: он уже сидит в сокете — будим initiator с его хостом"
    );
    assert!(step.abort.is_empty() && ft.s5b_offers.is_empty());
    assert!(matches!(
        &step.events[0],
        FtEvent::S5bOfferAccepted { sid, .. } if sid == "sid9"
    ));

    // Result без streamhost-used (просроченный компонент) — тот хост, что
    // предлагали сами; простейший Prosody так и отвечает.
    pending_offer(&mut ft, "s5bof-sidA", "sidA", "proxy65.montague.tld");
    let step = s5b_route(&result("s5bof-sidA"), &mut ft, "me@example.org", "off", false).unwrap();
    assert_eq!(step.wake[0].1, "proxy65.montague.tld");

    // Отказ пира снимает задачу и объясняет причину.
    pending_offer(&mut ft, "s5bof-sidB", "sidB", "proxy65.montague.tld");
    let step = s5b_route(
        &error("s5bof-sidB", "not-acceptable"),
        &mut ft,
        "me@example.org",
        "off",
        false,
    )
    .unwrap();
    assert_eq!(step.abort[0].0, "sidB");
    assert!(matches!(
        &step.events[0],
        FtEvent::S5bFailed { step, .. } if step.as_str() == "offer"
    ));

    assert!(
        s5b_route(&result("s5bof-nothing"), &mut ft, "me@example.org", "off", false).is_none(),
        "ответ на чужой offer — не наша станция"
    );
}

#[test]
fn t_the_proxies_answer_to_activate_wakes_the_socket_writer() {
    // activate живёт отдельно от offers: реестр offer к этому моменту уже
    // пуст (result на offer его снял), а sid зашит в id станций.
    let mut ft = FtState::new();
    let step = s5b_route(&result("s5bact-sidC"), &mut ft, "me@example.org", "off", false)
        .expect("ответ прокси на activate — наша станция");
    assert_eq!(step.activate, vec![("sidC".to_string(), None)]);
    assert!(
        step.wake.is_empty() && step.abort.is_empty() && step.events.is_empty(),
        "result на activate — тихий сигнал, pane-строку печатает задача"
    );

    let step = s5b_route(
        &error("s5bact-sidD", "not-allowed"),
        &mut ft,
        "me@example.org",
        "off",
        false,
    )
    .unwrap();
    let (sid, err) = step.activate.into_iter().next().expect("ветка activate");
    assert_eq!(sid, "sidD");
    assert!(
        err.as_ref().is_some_and(|e| e.contains("not-allowed")),
        "условие отказа обязано дойти до pane: {err:?}"
    );

    assert!(
        s5b_route(&result("unrelated-id"), &mut ft, "me@example.org", "off", false).is_none(),
        "чужой id — мимо"
    );
}

#[test]
fn t_the_discovery_chain_arms_probes_and_lands_on_an_address() {
    let mut ft = FtState::new();
    ft.s5b_items_id = Some("s5bdisc-1".into());
    ft.s5b_discovery_in_flight = true;
    let items = items_answer(
        "s5bdisc-1",
        "<item jid='proxy65.montague.tld'/><item jid='muc.montague.tld'/>",
    );
    let step = s5b_route(&items, &mut ft, "me@example.org", "off", false).unwrap();
    let names: Vec<String> = step.out.iter().map(|p| p.to.to_string()).collect();
    assert_eq!(&names[..2], ["proxy65.montague.tld", "muc.montague.tld"]);
    assert!(
        names.contains(&"proxy65.example.org".to_string())
            && names.contains(&"proxy.example.org".to_string()),
        "типовые имена своего домена пробуем даже когда items их не перечислили: {names:?}"
    );
    assert!(step.out.iter().all(|p| p.ns == crate::xep_0363::NS_DISCO_INFO));

    let info = info_answer(
        &step.out[0].id.clone(),
        "<identity category='proxy' type='bytestreams' name='Socks5 Bytestreams'/>\
         <feature var='http://jabber.org/protocol/bytestreams'/>",
    );
    let step = s5b_route(&info, &mut ft, "me@example.org", "off", false).unwrap();
    assert_eq!(step.out.len(), 1, "совпала identity — просим сетевой адрес");
    assert_eq!(step.out[0].ns, crate::xep_0065::NS_BYTESTREAMS);

    let addr = answer(
        &step.out[0].id.clone(),
        "<query xmlns='http://jabber.org/protocol/bytestreams'>\
         <streamhost host='192.0.2.7' port='5000'/></query>",
    );
    let step = s5b_route(&addr, &mut ft, "me@example.org", "off", false).unwrap();
    assert!(matches!(
        &step.events[0],
        FtEvent::S5bProxyDiscovered { host, port, .. }
            if host.as_str() == "192.0.2.7" && *port == 5000
    ));
    assert_eq!(ft.s5b_proxy.as_ref().map(|p| p.2), Some(5000));
    assert!(!ft.s5b_discovery_in_flight, "цепочка завершена");
}

#[test]
fn t_unfit_candidates_end_the_chain_with_a_reason() {
    let mut ft = FtState::new();
    ft.s5b_items_id = Some("s5bdisc-2".into());
    ft.s5b_discovery_in_flight = true;
    let mut step = s5b_route(
        &items_answer("s5bdisc-2", ""),
        &mut ft,
        "me@example.org",
        "off",
        false,
    )
    .unwrap();
    assert_eq!(step.out.len(), 2, "пустой items — два конвенциальных имени");
    let ids: Vec<String> = step.out.iter().map(|p| p.id.clone()).collect();
    for (n, id) in ids.iter().enumerate() {
        let bad = info_answer(
            id,
            "<identity category='conference' type='text'/>\
             <feature var='http://jabber.org/protocol/disco#info'/>",
        );
        step = s5b_route(&bad, &mut ft, "me@example.org", "off", false).unwrap();
        if n + 1 < ids.len() {
            assert!(step.events.is_empty(), "кандидаты ещё не исчерпаны");
        }
    }
    assert!(matches!(&step.events[0], FtEvent::S5bProxyNotFound { .. }));
    assert!(!ft.s5b_discovery_in_flight, "незавершённый поиск не должен зависать");
}

#[test]
fn t_a_manually_pinned_proxy_is_not_replaced_by_another_ones_address() {
    let mut ft = FtState::new();
    ft.s5b_override = Some("proxy65.other.org".into());
    ft.s5b_addr_probes
        .insert("s5baddr-7".into(), jid("proxy65.montague.tld"));
    let addr = answer(
        "s5baddr-7",
        "<query xmlns='http://jabber.org/protocol/bytestreams'>\
         <streamhost host='192.0.2.7' port='5000'/></query>",
    );
    let step = s5b_route(&addr, &mut ft, "me@example.org", "off", false).unwrap();
    assert!(step.events.is_empty(), "адрес непиннутого прокси — не наш прокси");
    assert!(ft.s5b_proxy.is_none());
    assert!(ft.s5b_last_error.is_some(), "причина отказа обязана быть видна");
}

#[test]
fn t_the_receive_loop_hands_offers_to_the_machine_before_the_roster() {
    let mod_src = std::fs::read_to_string("src/xmpp/mod.rs").expect("источник читается");
    let (before_roster, _) = mod_src
        .split_once("// Ростер:")
        .expect("блок ростера на месте");
    assert!(
        before_roster.contains("s5b_route(&other"),
        "IQ обязаны отдавать машине S5B раньше ростера"
    );
    assert!(
        before_roster.contains("s5b_session_register(&recv.sid)"),
        "sid резервируют на время CONNECT, чтобы дубль оферты был отбит, а не принят дважды"
    );
}
