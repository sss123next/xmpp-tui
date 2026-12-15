//! Delivery Receipts (XEP-0184): wire-protocol helpers.
//!
//! Содержит чистые функции для формирования запросов подтверждения доставки,
//! парсинга ответов, и определения необходимости ответа.
//! Выделено из `xmpp/mod.rs` по аналогии с `xep_0313.rs`.

/// namespace подтверждения доставки.
pub const NS_RECEIPTS: &str = "urn:xmpp:receipts";

/// Проверить, содержит ли сообщение запрос подтверждения (`<request/>`).
pub fn has_receipt_request(msg: &xmpp_parsers::message::Message) -> bool {
    msg.payloads
        .iter()
        .any(|el| el.is("request", NS_RECEIPTS))
}

/// Отвечать ли на пришедший `<request/>`.
///
/// Только на личное сообщение. XEP-0184 §5.3 не рекомендует `<request/>`
/// в `type='groupchat'`: ack приходит по одному от каждого участника, так что
/// реплика в комнате на N человек стоит N лишних станций. Комната ещё и
/// возвращает мою же станцию как есть, поэтому улетевший в комнату запрос
/// возвращался ко мне самому. Не отвечаем вовсе.
pub fn should_answer_receipt(msg: &xmpp_parsers::message::Message) -> bool {
    msg.type_ != xmpp_parsers::message::MessageType::Groupchat && has_receipt_request(msg)
}

/// Извлечь `id` подтверждения доставки из сообщения (`<received id='...'/>`).
pub fn extract_receipt_id(msg: &xmpp_parsers::message::Message) -> Option<String> {
    for el in &msg.payloads {
        if el.is("received", NS_RECEIPTS) {
            return Some(el.attr("id").unwrap_or_default().to_string());
        }
    }
    None
}

/// Построить элемент `<received id='...'/>` для подтверждения доставки.
///
/// `msg_id` — `@id` входящей станции, то есть данные собеседника.
/// minidom экранирует значение сам, поэтому `&` и `"` в id не сломают XML.
pub fn build_received_element(msg_id: Option<&str>) -> minidom::Element {
    let mut builder = minidom::Element::builder("received", NS_RECEIPTS);
    if let Some(id) = msg_id {
        builder = builder.attr(minidom::rxml::xml_ncname!("id").to_owned(), id);
    }
    builder.build()
}

/// Построить элемент `<request xmlns='urn:xmpp:receipts'/>`.
pub fn build_request_element() -> minidom::Element {
    minidom::Element::builder("request", NS_RECEIPTS).build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmpp_parsers::message::{Message, MessageType};

    fn msg_with_payload(type_: MessageType, payload: minidom::Element) -> Message {
        let mut msg = Message::new(None);
        msg.type_ = type_;
        msg.payloads.push(payload);
        msg
    }

    fn msg_with_receipt_id(type_: MessageType, id: Option<&str>) -> Message {
        let el = build_received_element(id);
        msg_with_payload(type_, el)
    }

    #[test]
    fn test_has_receipt_request_detects_request() {
        let el = build_request_element();
        let msg = msg_with_payload(MessageType::Chat, el);
        assert!(has_receipt_request(&msg));
    }

    #[test]
    fn test_has_receipt_request_no_request() {
        let msg = Message::new(None);
        assert!(!has_receipt_request(&msg));
    }

    #[test]
    fn test_has_receipt_request_other_payload() {
        let el = minidom::Element::builder("other", "urn:xmpp:example").build();
        let msg = msg_with_payload(MessageType::Chat, el);
        assert!(!has_receipt_request(&msg));
    }

    #[test]
    fn test_should_answer_receipt_chat() {
        let req = build_request_element();
        let msg = msg_with_payload(MessageType::Chat, req);
        assert!(should_answer_receipt(&msg));
    }

    #[test]
    fn test_should_answer_receipt_groupchat_rejected() {
        let req = build_request_element();
        let msg = msg_with_payload(MessageType::Groupchat, req);
        assert!(!should_answer_receipt(&msg));
    }

    #[test]
    fn test_should_answer_receipt_without_request() {
        let msg = Message::new(None);
        assert!(!should_answer_receipt(&msg));
    }

    #[test]
    fn test_extract_receipt_id_finds_id() {
        let msg = msg_with_receipt_id(MessageType::Chat, Some("msg-123"));
        assert_eq!(extract_receipt_id(&msg), Some("msg-123".into()));
    }

    #[test]
    fn test_extract_receipt_id_without_id() {
        let msg = msg_with_receipt_id(MessageType::Chat, None);
        assert_eq!(extract_receipt_id(&msg), Some("".into()));
    }

    #[test]
    fn test_extract_receipt_id_no_receipt() {
        let msg = Message::new(None);
        assert_eq!(extract_receipt_id(&msg), None);
    }

    #[test]
    fn test_extract_receipt_id_other_namespace() {
        let el = minidom::Element::builder("received", "urn:xmpp:other").build();
        let msg = msg_with_payload(MessageType::Chat, el);
        assert_eq!(extract_receipt_id(&msg), None);
    }

    #[test]
    fn test_build_received_element_with_id() {
        let el = build_received_element(Some("test-id"));
        assert_eq!(el.name(), "received");
        assert_eq!(el.ns(), "urn:xmpp:receipts");
        assert_eq!(el.attr("id"), Some("test-id"));
    }

    #[test]
    fn test_build_received_element_without_id() {
        let el = build_received_element(None);
        assert_eq!(el.name(), "received");
        assert_eq!(el.ns(), "urn:xmpp:receipts");
        assert!(el.attr("id").is_none());
    }

    #[test]
    fn test_build_request_element() {
        let el = build_request_element();
        assert_eq!(el.name(), "request");
        assert_eq!(el.ns(), "urn:xmpp:receipts");
    }
}
