//! Message Archive Management (XEP-0313): MAM wire-protocol helpers.
//!
//! Содержит чистые функции для работы с MAM-архивом: формирование
//! запросов, парсинг ответов, расчёт временных окон.
//! Выделено из `xmpp/mod.rs` в ходе рефакторинга.

use crate::config::MamConfig;
use crate::xmpp::parse_xep0082_stamp;

/// Сколько часов архива просить при пустой истории (первый запуск).
pub(crate) const MAM_FIRST_RUN_WINDOW_SECS: i64 = 24 * 3600;

/// Самая ранняя дата, которую сервер MAM обычно соглашается принять как
/// `start` (2010-01-01). Нижняя граница окна в [`mam_start`] — но только пока
/// она не оказалась позже верхней: см. кламп там же.
pub(crate) const MAM_QUERY_FLOOR_TS: i64 = 1_262_304_000;

/// Статус выгрузки архива по `<fin/>` (XEP-0313 §4); `None`, если станция к
/// MAM отношения не имеет.
pub fn mam_fin_status(payload: &minidom::Element) -> Option<&'static str> {
    if !payload.is("fin", "urn:xmpp:mam:2") {
        return None;
    }
    Some(match payload.attr("complete") {
        Some("false") => "MAM: archive replay incomplete (page limit)",
        _ => "MAM: archive replay complete",
    })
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
        assert_eq!(mam_fin_status(&fin2), Some("MAM: archive replay complete"));

        let fin3: minidom::Element = r#"<fin xmlns='urn:xmpp:mam:2' complete='false'/>"#
            .parse().unwrap();
        assert_eq!(mam_fin_status(&fin3), Some("MAM: archive replay incomplete (page limit)"));

        let not_fin: minidom::Element = r#"<iq xmlns='jabber:client'/>"#
            .parse().unwrap();
        assert_eq!(mam_fin_status(&not_fin), None);
    }
}
