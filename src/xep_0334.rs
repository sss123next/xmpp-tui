//! Message Processing Hints (XEP-0334): что отправитель просит сделать со
//! станцией после доставки.
//!
//! Из четырёх подсказок нас касается ровно одна — `<no-store/>`. Клиент ведёт
//! локальную историю (SQLite + FTS5-поиск), поэтому «не сохранять» для него не
//! вежливость, а прямой отказ от записи. Остальные решают чужие задачи:
//! `no-permanent-store` разрешает хранить, но не вечно, `store` требует
//! обратного, `unavailable` касается push-доставки. Подменять одно другим —
//! значит молча выбросить половину разговора либо сохранить то, что просили
//! не сохранять.

use minidom::Element;

/// Пространство имён подсказок (XEP-0334 §4).
pub const HINTS_NS: &str = "urn:xmpp:hints";

fn is_no_store(el: &Element) -> bool {
    el.is("no-store", HINTS_NS)
}

/// Есть ли `<no-store/>` среди детей уже разобранной станции — `payloads` у
/// `Message` есть ровно они, порядок и позиция относительно `<body/>` роли не
/// играют (XEP-0334 §2 вставляет подсказку куда угодно в станцию).
pub fn payloads_no_store(payloads: &[Element]) -> bool {
    payloads.iter().any(is_no_store)
}

/// То же для станции, которая до `Message` ещё не разобрана: `<message/>`
/// внутри `<forwarded/>` (XEP-0313) или внутри `<sent/>`/`<received/>`
/// (XEP-0280) — подсказка переезжает в архив вместе с оригиналом.
pub fn stanza_no_store(stanza: &Element) -> bool {
    stanza.children().any(is_no_store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payloads(inner: &str) -> Vec<Element> {
        let stanza: Element = format!("<message xmlns='jabber:client'>{inner}</message>")
            .parse()
            .expect("тестовая станция обязана разбираться");
        stanza.children().cloned().collect()
    }

    #[test]
    fn t_no_store_hint_is_recognised() {
        assert!(
            payloads_no_store(&payloads("<no-store xmlns='urn:xmpp:hints'/>")),
            "отправитель прямо сказал не сохранять станцию"
        );
        assert!(
            payloads_no_store(&payloads(
                "<body>тело</body><no-store xmlns='urn:xmpp:hints'/>"
            )),
            "позиция подсказки внутри станции не значима"
        );
    }

    /// Три остальные подсказки — не про «не хранить»; слить их в одну значит
    /// начать выбрасывать обычные сообщения.
    #[test]
    fn t_other_hints_do_not_block_storing() {
        for xml in [
            "",
            "<store xmlns='urn:xmpp:hints'/>",
            "<no-permanent-store xmlns='urn:xmpp:hints'/>",
            "<unavailable xmlns='urn:xmpp:hints'/>",
        ] {
            assert!(
                !payloads_no_store(&payloads(xml)),
                "не подсказка `<no-store/>`: {xml}"
            );
        }
    }

    #[test]
    fn t_a_hint_from_a_foreign_namespace_is_not_a_hint() {
        assert!(
            !payloads_no_store(&payloads("<no-store xmlns='urn:example:hints'/>")),
            "локальное имя совпало, пространство имён — нет"
        );
    }

    #[test]
    fn t_the_stanza_form_sees_the_hint_inside_a_forwarded_copy() {
        let inner: Element = concat!(
            "<message xmlns='jabber:client' from='alice@example.org' type='chat'>",
            "<no-store xmlns='urn:xmpp:hints'/><body>секрет</body></message>"
        )
        .parse()
        .unwrap();
        assert!(stanza_no_store(&inner));

        let plain: Element = concat!(
            "<message xmlns='jabber:client' from='alice@example.org' type='chat'>",
            "<body>обычное</body></message>"
        )
        .parse()
        .unwrap();
        assert!(!stanza_no_store(&plain));
    }
}
