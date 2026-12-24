//! Message Archive Management (XEP-0313): MAM wire-protocol helpers.
//!
//! Содержит чистые функции для работы с MAM-архивом: формирование
//! запросов, парсинг ответов, расчёт временных окон.
//! Выделено из `xmpp/mod.rs` в ходе рефакторинга.

use crate::config::MamConfig;
use crate::xmpp::{format_rfc3339, parse_xep0082_stamp};
use xmpp_parsers::jid::{BareJid, Jid};

/// Сколько часов архива просить при пустой истории (первый запуск).
pub(crate) const MAM_FIRST_RUN_WINDOW_SECS: i64 = 24 * 3600;

/// Пространство имён RSM (XEP-0059).
pub const RSM_NS: &str = "http://jabber.org/protocol/rsm";

/// Самая ранняя дата, которую сервер MAM обычно соглашается принять как
/// `start` (2010-01-01). Нижняя граница окна в [`mam_start`] — но только пока
/// она не оказалась позже верхней: см. кламп там же.
pub(crate) const MAM_QUERY_FLOOR_TS: i64 = 1_262_304_000;

/// Объявил ли сервер страницу полной (XEP-0313 §4.2).
///
/// Полной страницей считается только `complete='true'`: §4.2 велит ставить его
/// ровно тогда, когда результатов не касался постраничный лимит, а иначе —
/// «MUST either omit the 'complete' attribute, or give it a value of 'false'».
/// Отсутствие атрибута потому читается как «неполно», а не как «неизвестно»:
/// сервер этим самым сказал, что страница не последняя. Прежнее прочтение
/// (отсутствие = «полно») было отступлением ради сборок mod_mam, не пишущих
/// атрибут, и на живой сети оно выдавало вырезанную лимитом выкладку за
/// «archive replay complete» — человек видел «всё», хотя страница была обрезана.
fn fin_is_complete(payload: &minidom::Element) -> bool {
    payload.attr("complete") == Some("true")
}

/// Отдал ли сервер выкладку стабильной (XEP-0313 §4.2).
///
/// Асимметрия с [`fin_is_complete`] предписана той же §4.2 и в ней записана
/// прямо: нестабильные данные сервер MUST помечать `stable='false'`, стабильные
/// — `stable='true'` «or no such attribute». Здесь отсутствие атрибута и правда
/// означает стабильность, а всё, что не равно `'false'`, стабильностью и
/// остаётся: значение `'FALSE'` или мусор атрибутом нестабильности не является.
fn fin_is_stable(payload: &minidom::Element) -> bool {
    payload.attr("stable").is_none_or(|v| v != "false")
}

/// Статус выгрузки архива по `<fin/>` (XEP-0313 §4.2); `None`, если станция к
/// MAM отношения не имеет.
pub fn mam_fin_status(payload: &minidom::Element) -> Option<&'static str> {
    if !payload.is("fin", "urn:xmpp:mam:2") {
        return None;
    }
    Some(if fin_is_complete(payload) {
        "MAM: archive replay complete"
    } else {
        "MAM: archive replay incomplete (page limit)"
    })
}

/// Разобранный `<fin/>`: статус для пользователя плюс RSM-курсоры (XEP-0059).
#[derive(Debug, PartialEq, Eq)]
pub struct MamFinPage {
    /// Страница полная — продолжать нечего (XEP-0313 §4.2).
    pub complete: bool,
    /// Готовая строка статуса; согласована с [`Self::complete`] — расхождение
    /// «пользователю одно, движку другое» и было ошибкой.
    pub status: &'static str,
    /// `<fin stable='false'/>` — сервер предупредил, что результаты могут
    /// измениться (кластерное хранилище не сошлось, временный сбой). Такую
    /// выкладку нельзя считать окончательной: XEP-0313 §4.2 велит клиенту
    /// позднее переспросить, а не кэшировать её надолго.
    pub stable: bool,
    /// `<after/>` — курсор forward-пагинации.
    pub rsm_after: Option<String>,
    /// `<first/>` — самый старый UID страницы; им и уходят ещё раньше через
    /// `<before>` (сервер на backward-запрос `<after>` не шлёт).
    pub rsm_first: Option<String>,
    /// `<fin queryid='…'/>` — наш же идентификатор запроса, который сервер
    /// соизволил повторить. Обязан он повторять его лишь в `<result/>` (§4.2),
    /// поэтому `None` — не несовпадение, а просто отсутствие подсказки.
    pub queryid: Option<String>,
}

/// Разбор финишного IQ (XEP-0313 §4.2): `<fin/>` с обёрнутым `<set/>` (XEP-0059
/// §2.2 — отвечающая сторона обязана вложить `<first/>`/`<last/>`, но отсутствие
/// курсора ошибкой не считается).
pub fn mam_fin_page(payload: &minidom::Element) -> Option<MamFinPage> {
    let status = mam_fin_status(payload)?;
    let set = payload.children().find(|c| c.is("set", RSM_NS));
    let rsm = |name: &str| -> Option<String> {
        set.and_then(|s| {
            s.children()
                .find(|c| c.is(name, RSM_NS))
                .map(|c| c.text())
                // Пустой `<after/>` — не курсор: с ним уйдёт `<after></after>`,
                // сервер вернёт первую страницу, и её же мы позовём снова. Пустой
                // `<first/>` читается как пустой `<before/>`, то есть «последняя
                // страница», — backward-пагинация пошла бы по кругу. Пробелы
                // срезаются: UID — непрозрачный токен, а `<first>` с переносами
                // строки из размеченного ответа курсором не является.
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
    };
    Some(MamFinPage {
        complete: fin_is_complete(payload),
        status,
        stable: fin_is_stable(payload),
        rsm_after: rsm("after"),
        rsm_first: rsm("first"),
        // Пустой атрибут — то же самое, что отсутствующий: сравнивать с ним
        // свой идентификатор значит наровиться на ложное несовпадение.
        queryid: payload
            .attr("queryid")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
    })
}

/// Параметры одного MAM-запроса (XEP-0313 §4/§4.1 + XEP-0059 §2.2).
#[derive(Debug, Clone)]
pub struct MamQuery<'a> {
    /// Собеседник или комната: из него берётся `with` и адресат для MUC.
    pub target: &'a Jid,
    /// Поле `start` — уже в штампе XEP-0082.
    pub start: Option<&'a str>,
    /// Поле `end` — unix-время, форматируется здесь же.
    pub end: Option<i64>,
    /// RSM `max`; 0 — страницу не ограничивать (тогда `<set/>` не шлём).
    pub max: u32,
    /// Комнатный архив: `with` не шлём, IQ идёт прямо на комнату.
    pub groupchat: bool,
    /// Личный архив без `with` — некоторые серверы с фильтром молчат.
    pub no_with_filter: bool,
    /// `<before/>`: `Some("")` — последняя страница (XEP-0059 §2.5).
    pub rsm_before: Option<&'a str>,
    /// `<after>` — forward-курсор.
    pub rsm_after: Option<&'a str>,
    /// `queryid` на самом `<query/>` (§4). Клиент вправе его не слать; шлём
    /// свой — ради того и права: сервер обязан повторить его в каждом
    /// `<result/>` (§4.2), так что выкладка перестаёт быть «какой-то вообще», а
    /// привязывается к конкретному запросу.
    pub queryid: Option<&'a str>,
}

/// Экранить текст, пришедший извне (JID собеседника, RSM-курсор от сервера).
///
/// Курсор — данные сервера, `with` — JID контрагента: в обоих местах спецсимвол
/// `&` или `<` ломает разбор станции (`MAM query parse error`) и выгрузка
/// молча не начинается.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&apos;")
        .replace('"', "&quot;")
}

/// Собрать `<query xmlns='urn:xmpp:mam:2'>` — нагрузку IQ type='set'.
///
/// Форма XEP-0004 (`type='submit'`, скрытое `FORM_TYPE` по XEP-0068) плюс
/// RSM по XEP-0059: `<max/>` первым, как в примерах спецификации, и ровно один
/// из `<before/>`/`<after/>` — вместе они недопустимы.
pub fn mam_query_xml(q: &MamQuery) -> String {
    let mut xml = match q.queryid {
        Some(id) => format!(
            "<query xmlns='urn:xmpp:mam:2' queryid='{}'>\n  ",
            esc(id)
        ),
        None => String::from("<query xmlns='urn:xmpp:mam:2'>\n  "),
    };
    xml.push_str(
        "<x xmlns='jabber:x:data' type='submit'>\n    \
         <field var='FORM_TYPE' type='hidden'><value>urn:xmpp:mam:2</value></field>\n",
    );
    if let Some(start) = q.start {
        xml.push_str(&format!("    <field var='start'><value>{}</value></field>\n", esc(start)));
    }
    if let Some(end_ts) = q.end {
        match format_rfc3339(end_ts) {
            Some(end) => xml.push_str(&format!("    <field var='end'><value>{end}</value></field>\n")),
            None => tracing::warn!("MAM end={end_ts}: не удалось отформатировать как RFC 3339, пропускаем"),
        }
    }
    if !q.groupchat && !q.no_with_filter {
        // Личный архив §3.5.2: фильтр по собеседнику — голым JID'ом, сервер
        // сравнивает поле с to/from, ресурс только помешал бы.
        xml.push_str(&format!(
            "    <field var='with'><value>{}</value></field>\n",
            esc(&q.target.to_bare().to_string())
        ));
    }
    xml.push_str("  </x>\n");
    if q.max > 0 {
        xml.push_str(&format!("  <set xmlns='{RSM_NS}'>\n    <max>{}</max>\n", q.max));
        if let Some(after) = q.rsm_after {
            xml.push_str(&format!("    <after>{}</after>\n", esc(after)));
        } else if let Some(before) = q.rsm_before {
            // Пустой `<before/>` — специальная форма XEP-0059 §2.5: последняя
            // страница, то есть последние `max` сообщений архива.
            if before.is_empty() {
                xml.push_str("    <before/>\n");
            } else {
                xml.push_str(&format!("    <before>{}</before>\n", esc(before)));
            }
        }
        xml.push_str("  </set>\n");
    }
    xml.push_str("</query>");
    xml
}

/// Куда слать запрос: §3.3 обязывает сервер отдавать личный архив на bare-JID
/// пользователя (ему и шлём — `account.jid`), а комнатный — на самой комнате.
pub fn mam_query_to(groupchat: bool, target: &Jid, server: &BareJid) -> Jid {
    if groupchat {
        target.clone()
    } else {
        server.clone().into()
    }
}

/// Надо ли к комнатному запросу добавить второй — в личный архив своего
/// сервера с `with=<комната>`.
///
/// Комната на чужом хосте отвечает архивом только если там включён
/// `mod_mam_muc`; у нас же пропущенный через себя трафик нередко лежит в
/// личном архиве (`XEP-0313`), и для s2s-комнаты это единственный способ
/// увидеть историю. Окно при этом берётся то же самое — добавка догружает
/// именно запрошенный промежуток.
///
/// Курсор не передаём никогда: `<before/>`/`<after/>` — идентификатор из
/// набора результатов конкретного архива, в чужом архиве такой станции нет
/// (сервер ответит `item-not-found`). Пустой `<before/>` — не курсор, а форма
/// XEP-0059 §2.5 «последняя страница», она осмысленна и в другом архиве.
pub fn should_ask_local_copy(groupchat: bool, rsm_before: Option<&str>, rsm_after: Option<&str>) -> bool {
    groupchat && rsm_after.is_none() && rsm_before.map_or(true, |b| b.is_empty())
}

/// Идентификатор вспомогательного запроса локальной копии. Отказ своего
/// сервера — не событие для пользователя: личного архива комнаты может не
/// быть вовсе, а в движок этот ответ всё равно не идёт (см.
/// `request_mam_for_jid`).
pub fn is_mam_local_copy_id(id: &str) -> bool {
    id.starts_with("mamloc-")
}


/// С какой даты просить MAM-архив (поле `start`, XEP-0082).
pub fn mam_start(cfg: &MamConfig, last_seen: Option<i64>, now: i64) -> Option<String> {
    use time::OffsetDateTime;

    if let Some(since) = cfg.since.as_deref().map(str::trim) {
        if !since.is_empty() {
            match parse_xep0082_stamp(since) {
                Some(_) => return Some(since.to_string()),
                None => tracing::warn!(
                    "mam.since = {since:?} не разобрано как дата XEP-0082, считаю границу сам"
                ),
            }
        }
    }

    let overlap = i64::from(cfg.overlap_minutes) * 60;
    let start = match last_seen {
        Some(ts) => ts.saturating_sub(overlap),
        None => now.saturating_sub(MAM_FIRST_RUN_WINDOW_SECS),
    };
    let start = start.clamp(MAM_QUERY_FLOOR_TS.min(now), now);
    OffsetDateTime::from_unix_timestamp(start)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()
}

/// Писать ли сообщение в историю. `mam.log_muc = false` (по умолчанию)
/// оставляет в БД только личные: комнатный флуд занимает FTS5-индекс и
/// всплывает в `/search` по личному разговору.
pub fn stores_in_history(groupchat: bool, log_muc: bool) -> bool {
    !groupchat || log_muc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MamConfig;

    const DAY: i64 = 86400;
    const T2020: i64 = 1_577_836_800; // 2020-01-01T00:00:00Z

    fn mam_cfg(overlap: u32, since: Option<&str>) -> MamConfig {
        MamConfig {
            enabled: true,
            max_stanzas: 0,
            overlap_minutes: overlap,
            since: since.map(|s| s.to_string()),
            log_muc: true,
            min_messages: 0,
        }
    }

    #[test]
    fn test_mam_start_from_last_stored_with_overlap() {
        let cfg = mam_cfg(30, None);
        let start = mam_start(&cfg, Some(T2020), T2020 + DAY).expect("граница есть");
        let parsed = crate::xmpp::parse_xep0082_stamp(&start).expect("RFC 3339");
        assert_eq!(parsed, T2020 - 30 * 60, "start = last_seen - overlap");
    }

    #[test]
    fn test_mam_start_first_run_window_is_a_day() {
        let cfg = mam_cfg(0, None);
        let start = mam_start(&cfg, None, T2020).expect("граница есть");
        let parsed = crate::xmpp::parse_xep0082_stamp(&start).expect("RFC 3339");
        assert_eq!(parsed, T2020 - MAM_FIRST_RUN_WINDOW_SECS, "первый запуск = now - 24h");
        assert!(start.starts_with("2019-12-31T"), "сутки назад — прошлый год");
    }

    #[test]
    fn test_mam_start_never_in_the_future() {
        let cfg = mam_cfg(0, None);
        let start = mam_start(&cfg, Some(T2020 + DAY), T2020).expect("граница есть");
        let parsed = crate::xmpp::parse_xep0082_stamp(&start).expect("RFC 3339");
        assert!(parsed <= T2020, "граница не позже now, даже при last_seen > now");
    }

    #[test]
    fn test_mam_start_clamped_to_floor() {
        let cfg = mam_cfg(0, None);
        let floor_ts = MAM_QUERY_FLOOR_TS;
        // now после floor — clamp видит low=floor, high=now, так что
        // start без last_seen (= now - 24h) втыкается в floor.
        let start = mam_start(&cfg, None, floor_ts + DAY).expect("граница есть");
        let parsed = crate::xmpp::parse_xep0082_stamp(&start).expect("RFC 3339");
        assert!(parsed >= floor_ts, "граница не ниже MAM_QUERY_FLOOR_TS");
    }

    #[test]
    fn test_mam_since_overrides_but_garbage_does_not_disable() {
        let cfg = mam_cfg(0, Some("2019-01-01T00:00:00Z"));
        let start = mam_start(&cfg, Some(T2020), T2020).expect("граница есть");
        assert_eq!(start, "2019-01-01T00:00:00Z", "since приоритетнее last_seen");

        let cfg2 = mam_cfg(60, Some("not-a-date"));
        let start2 = mam_start(&cfg2, Some(T2020), T2020).expect("граница есть");
        let parsed = crate::xmpp::parse_xep0082_stamp(&start2).expect("RFC 3339");
        assert_eq!(parsed, T2020 - 3600, "мусорный since → overlap");
    }

    #[test]
    fn test_stores_in_history_respects_log_muc() {
        assert!(stores_in_history(false, false), "личное пишется всегда");
        assert!(stores_in_history(true, true), "комнатное — по флагу");
        assert!(!stores_in_history(true, false), "комнатное без флага не пишется");
    }

    #[test]
    fn test_mam_fin_reports_a_completed_replay() {
        let fin: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2' complete='true'/>"#
            .parse().unwrap();
        assert_eq!(mam_fin_status(&fin), Some("MAM: archive replay complete"));

        let fin2: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2'/>"#
            .parse().unwrap();
        assert_eq!(
            mam_fin_status(&fin2),
            Some("MAM: archive replay incomplete (page limit)"),
            "`complete` отсутствует — по §4.2 это «страница не последняя»"
        );

        let fin3: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2' complete='false'/>"#
            .parse().unwrap();
        assert_eq!(mam_fin_status(&fin3), Some("MAM: archive replay incomplete (page limit)"));

        let not_fin: minidom::Element = r#"<iq xmlns='jabber:client'/>"#
            .parse().unwrap();
        assert_eq!(mam_fin_status(&not_fin), None);
    }

    /// §4.2 определяет полную страницу единственным способом: сервер MUST
    /// поставить `complete='true'`, а «If it is not the last page of the result
    /// set, the server MUST either omit the 'complete' attribute, or give it a
    /// value of 'false'». Отсутствие атрибута — не «неизвестно», а прямой ответ
    /// «страница не последняя». `stable` читается противоположно, и это тоже
    /// §4.2: нестабильность MUST помечаться `stable='false'`, стабильное —
    /// `stable='true'` «or no such attribute».
    #[test]
    fn test_mam_fin_reads_complete_and_stable_in_opposite_directions() {
        let bare: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2'/>"#
            .parse().unwrap();
        assert_eq!(
            mam_fin_status(&bare).unwrap(),
            "MAM: archive replay incomplete (page limit)",
            "<fin/> без `complete` — неполная страница"
        );
        assert!(
            mam_fin_page(&bare).expect("<fin/>").stable,
            "тот же `<fin/>` без `stable` — стабильная выкладка"
        );

        let odd: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2' complete='TRUE' stable='TRUE'/>"#
            .parse().unwrap();
        let page = mam_fin_page(&odd).expect("<fin/>");
        assert!(!page.complete, "не `'true'` — не полная страница");
        assert!(page.stable, "не `'false'` — не нестабильная");
    }

    /// Комната на чужом хосте может архив не отдавать вовсе, а его копия —
    /// лежать в личном архиве нашего сервера. Поэтому комнатный запрос
    /// заводит и второй — но только пока не перешёл на чужие курсоры.
    #[test]
    fn t_комнатный_запрос_зовёт_локальную_копию_архива() {
        // Первая страница по времени окна — просим и локальную копию.
        assert!(should_ask_local_copy(true, None, None));
        // Пустой `<before/>` — форма «дай последнюю страницу» (XEP-0059 §2.5),
        // а не курсор: в другом архиве она значит то же самое.
        assert!(should_ask_local_copy(true, Some(""), None));
        // Настоящий курсор принадлежит набору результатов конкретного архива:
        // в чужом такой станции нет, сервер ответит item-not-found.
        assert!(
            !should_ask_local_copy(true, Some("uid-42"), None),
            "курсор комнатного архива нельзя показывать личному"
        );
        assert!(!should_ask_local_copy(true, None, Some("uid-7")));
        // Личный архив сам себе дубль не нужен.
        assert!(!should_ask_local_copy(false, None, None));
    }

    /// Локальная копия — это запрос личного архива: адресатом обязан быть
    /// свой сервер, а `with` — комната. Иначе сервер принесёт всю переписку за
    /// окно, и строки чужих людей лягут в комнатную ленту.
    #[test]
    fn t_локальная_копия_идёт_на_свой_сервер_с_фильтром_по_комнате() {
        let room: Jid = "dev@conf.example".parse().unwrap();
        let server: BareJid = "example.org".parse().unwrap();

        assert_eq!(
            mam_query_to(false, &room, &server).to_string(),
            "example.org",
            "личный архив отдаётся на bare-JID пользователя (§3.3)"
        );

        let xml = mam_query_xml(&MamQuery {
            target: &room,
            start: Some("2020-01-01T00:00:00Z"),
            end: Some(T2020 + DAY),
            max: 50,
            groupchat: false,
            no_with_filter: false,
            rsm_before: Some(""),
            rsm_after: None,
            queryid: Some("mamloc-1"),
        });
        assert!(
            xml.contains("<field var='with'><value>dev@conf.example</value></field>"),
            "без `with` это был бы весь архив за окно: {xml}"
        );
        assert!(
            xml.contains("<field var='start'>") && xml.contains("<field var='end'>"),
            "копия обязана брать то же окно, а не «всё, что есть»: {xml}"
        );
        assert!(
            xml.contains("<before/>"),
            "форма «последняя страница» передаётся и в копии: {xml}"
        );
    }

    /// id добавочного запроса опознаётся по префиксу — по нему отсекаются и
    /// финиш, и отказ. `mam-` с `mamloc-` путаться не вправе: первый на
    /// отказ поднимает предупреждение в статус-буфер, второй — молчит.
    #[test]
    fn t_добавочный_запрос_узнаётся_по_префиксу_не_путаясь_с_основным() {
        assert!(is_mam_local_copy_id("mamloc-3"));
        assert!(
            !is_mam_local_copy_id("mam-3"),
            "основной запрос обязан по-прежнему доходить до движка"
        );
        assert!(!"mam-3".starts_with("mamloc-"));
    }
}
