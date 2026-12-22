//! File Transfer — HTTP Upload (XEP-0363) & In-Band Bytestreams (XEP-0047).
//!
//! ## HTTP Upload
//!
//! Discovery (disco#items → disco#info), slot request, HTTP PUT, выдача GET-ссылки
//! через Out-of-Band Data (XEP-0066).
//!
//! ## In-Band Bytestreams
//!
//! IBB-сессии: open/data/close через IQ-станзы. Base64-чанки с seq-номерами,
//! подтверждение каждого IQ-result. seq — u16, обёртка через 65535 → 0 не
//! означает конец; только `<close/>` завершает сессию.

use std::collections::HashMap;
use xmpp_parsers::jid::Jid;

// ---------------------------------------------------------------------------
// Namespaces
// ---------------------------------------------------------------------------

/// HTTP Upload (XEP-0363).
pub const NS_HTTP_UPLOAD: &str = "urn:xmpp:http:upload:0";
/// Service Discovery (XEP-0030).
pub const NS_DISCO_INFO: &str = "http://jabber.org/protocol/disco#info";
pub const NS_DISCO_ITEMS: &str = "http://jabber.org/protocol/disco#items";
/// Out-of-Band Data (XEP-0066).
pub const NS_OOB: &str = "jabber:x:oob";
/// In-Band Bytestreams (XEP-0047).
pub const NS_IBB: &str = "http://jabber.org/protocol/ibb";

// ---------------------------------------------------------------------------
// Типы для внешней интеграции
// ---------------------------------------------------------------------------

/// Результат запроса слота HTTP Upload (XEP-0363 §4).
#[derive(Debug, Clone)]
pub struct UploadSlot {
    /// PUT URL для загрузки файла.
    pub put_url: String,
    /// GET URL для скачивания (отправляем в чат).
    pub get_url: String,
    /// HTTP-заголовки, обязательные для PUT-запроса (Authorization, Cookie, Expires).
    pub headers: Vec<(String, String)>,
}

/// Разобранная ошибка HTTP Upload слота.
#[derive(Debug, Clone)]
pub enum UploadSlotError {
    /// file-too-large: запрошенный размер превышает лимит сервиса.
    FileTooLarge { max_size: u64 },
    /// retry: временная перегрузка, попробовать позже.
    Retry { stamp: Option<String> },
    /// not-allowed / forbidden: нет прав.
    NotAllowed,
    /// Другая XMPP-ошибка.
    Other { condition: String, text: String },
}

impl std::fmt::Display for UploadSlotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UploadSlotError::FileTooLarge { max_size } => {
                if *max_size == 0 {
                    write!(f, "File too large (server did not provide a size limit)")
                } else {
                    let human = if *max_size >= 1_048_576 {
                        format!("{} MiB", max_size / 1_048_576)
                    } else if *max_size >= 1024 {
                        format!("{} KiB", max_size / 1024)
                    } else {
                        format!("{max_size} bytes")
                    };
                    write!(
                        f,
                        "File too large. Maximum allowed: {human} ({max_size} bytes)"
                    )
                }
            }
            UploadSlotError::Retry { stamp } => {
                if let Some(s) = stamp {
                    write!(f, "Server busy, retry after {s}")
                } else {
                    write!(f, "Server busy, retry later")
                }
            }
            UploadSlotError::NotAllowed => {
                write!(f, "Upload not allowed")
            }
            UploadSlotError::Other { condition, text } => {
                if text.is_empty() {
                    write!(f, "{condition}")
                } else {
                    write!(f, "{condition}: {text}")
                }
            }
        }
    }
}

/// Событие файлообмена для проброса в TUI через XmppEvent.
#[derive(Debug)]
pub enum FtEvent {
    /// Ошибка запроса слота.
    UploadSlotFailed { id: String, error: UploadSlotError },
    /// HTTP PUT начат (прогресс-уведомление для TUI).
    UploadPutStarted { id: String },
    /// HTTP PUT завершён успешно; ссылка готова к отправке.
    UploadComplete {
        id: String,
        get_url: String,
        /// Кому отправить ссылку (если задано — TUI отправляет OOB-сообщение).
        peer: Option<Jid>,
    },
    /// HTTP PUT завершился ошибкой.
    UploadFailed { id: String, error: String },
    /// IBB: собеседник подтвердил `<open/>` (XEP-0047 §5) — сессия открыта.
    IbbSessionOpened {
        sid: String,
        from: Jid,
        block_size: u16,
    },
    /// IBB: получен чанк данных.
    IbbData {
        sid: String,
        seq: u16,
        received: usize,
        total: Option<usize>,
    },
    /// IBB: сессия завершена, все данные получены.
    IbbSessionClosed {
        sid: String,
        from: Jid,
        data: Vec<u8>,
    },
    /// IBB: сессия закрыта с ошибкой.
    IbbSessionFailed { sid: String, error: String },
    /// IBB: исходящая передача завершена.
    IbbSent { sid: String, peer: Jid },
    /// Информация о найденном upload-сервисе.
    UploadServiceDiscovered {
        service: String,
        max_file_size: Option<u64>,
    },
    /// Ошибка поиска upload-сервиса.
    UploadServiceDiscoveryFailed { error: String },
    /// Отчёт о статусе файлообмена (ответ на QueryStatus).
    StatusReport {
        pending_slots: usize,
        ibb_sessions: Vec<String>,
        upload_service: Option<String>,
        max_file_size: Option<u64>,
    },
}

/// Команда файлообмена для XmppCommand.
#[derive(Debug)]
pub enum FtCommand {
    /// Запросить слот HTTP Upload. После получения слота — PUT → отправка ссылки.
    RequestSlot {
        id: String,
        filename: String,
        file_size: u64,
        mime_type: String,
        /// Shared buffer — избегает клонирования в tokio::spawn.
        data: std::sync::Arc<Vec<u8>>,
        /// Кому отправить GET-ссылку после успешной загрузки.
        peer: Option<Jid>,
    },
    /// Поиск upload-компонента: disco#items на сервере.
    DiscoverService { server_jid: Jid },
    /// Disco#info на найденном сервисе — узнать max-file-size и подтвердить поддержку.
    DiscoverServiceInfo { service: Jid },
    /// IBB: отправить файл. Размер блока выбирает `[account.upload]`, а не
    /// тот, кто команду послал (см. `ibb_start`).
    IbbSend {
        peer: Jid,
        data: Vec<u8>,
        filename: String,
    },
    /// Запросить статус файлообмена (ответ — FtEvent::StatusReport).
    QueryStatus,
}

// ---------------------------------------------------------------------------
// IBB session tracking
// ---------------------------------------------------------------------------

/// IBB session state.
#[derive(Debug, Clone)]
pub struct IbbSession {
    pub sid: String,
    pub peer: Jid,
    pub block_size: u16,
    /// next seq to send (outgoing) or expected seq (incoming).
    pub seq: u16,
    /// Accumulated data (incoming).
    pub buffer: Vec<u8>,
    pub state: IbbState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbbState {
    Opening,
    Open,
    Closed,
}

/// Intent state for pending operations that wait for an IQ response.
#[derive(Debug)]
pub struct PendingSlot {
    pub filename: String,
    pub file_size: u64,
    pub mime_type: String,
    /// Shared buffer: tokio::spawn в handle_ft_iq клонирует только Arc.
    pub data: std::sync::Arc<Vec<u8>>,
    pub peer: Option<Jid>,
}

/// Состояние файлообмена (живёт в xmpp.rs event loop).
#[derive(Debug)]
pub struct FtState {
    /// Псевдонимы слотов по IQ id
    pub pending_slots: HashMap<String, PendingSlot>,
    /// IBB сессии по sid
    pub ibb_sessions: HashMap<String, IbbSession>,
    /// JID upload-компонента (после discovery)
    pub upload_service: Option<String>,
    /// max-file-size из disco#info
    pub max_file_size: Option<u64>,
    /// Флаг: discovery уже запущен (чтобы не дублировать)
    pub discovery_in_flight: bool,
    /// ID pending disco#items запроса
    pub disco_items_id: Option<String>,
    /// IBB Open, ожидающие IQ-result (iq_id → PendingIbbOpen).
    pub pending_ibb_opens: HashMap<String, PendingIbbOpen>,
    /// Активные исходящие IBB-сессии (sid → OutgoingIbb).
    pub outgoing_ibb: HashMap<String, OutgoingIbb>,
    /// disco#info-зонды в поисках компонента: iq id → JID кандидата.
    pub upload_probes: HashMap<String, Jid>,
    /// Последняя причина отказа кандидата — ею и объясняем неудачу, когда
    /// кандидаты кончились, а не молчим.
    pub upload_last_error: Option<String>,
    /// Счётчик id зондов. Машина discovery обязана быть чистой — общего
    /// атомарного `PING_COUNTER` и времени в ней быть не должно.
    pub probe_seq: u64,
}

impl FtState {
    pub fn new() -> Self {
        Self {
            pending_slots: HashMap::new(),
            ibb_sessions: HashMap::new(),
            upload_service: None,
            max_file_size: None,
            discovery_in_flight: false,
            disco_items_id: None,
            pending_ibb_opens: HashMap::new(),
            outgoing_ibb: HashMap::new(),
            upload_probes: HashMap::new(),
            upload_last_error: None,
            probe_seq: 0,
        }
    }

    /// Выдать id для следующего disco#info-зонда. Все зонды живут под одним
    /// префиксом и одним счётчиком, чтобы два разных источника id не могли
    /// столкнуться.
    pub fn next_probe_id(&mut self) -> String {
        let n = self.probe_seq;
        self.probe_seq += 1;
        format!("disco-upload-{n}")
    }

    /// Есть ли известный upload-сервис (готов к запросу слота)?
    pub fn has_upload_service(&self) -> bool {
        self.upload_service.is_some()
    }
}

// ---------------------------------------------------------------------------
// HTTP Upload helpers
// ---------------------------------------------------------------------------

/// RFC 3986 percent-encoding для filename (XEP-0363 требует percent-encode).
fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}

/// Построить XML slot-запроса (XEP-0363 §4).
///
/// Все не-ASCII символы filename percent-encoding — сервер HTTP Upload
/// их декодирует сам. Размер — точный в байтах, content-type — MIME.
pub fn build_slot_request(filename: &str, file_size: u64, mime_type: &str) -> String {
    let encoded = urlencoding(filename);
    format!(
        r#"<request xmlns='{ns}'
    filename='{enc}'
    size='{size}'
    content-type='{mime}'/>"#,
        ns = NS_HTTP_UPLOAD,
        enc = encoded,
        size = file_size,
        mime = mime_type,
    )
}

/// Разобрать `<slot>` ответ от upload-сервиса (XEP-0363 §4).
pub fn parse_slot_response(el: &minidom::Element) -> Option<UploadSlot> {
    if !el.is("slot", NS_HTTP_UPLOAD) {
        return None;
    }
    let put_el = el.children().find(|c| c.is("put", NS_HTTP_UPLOAD))?;
    let get_el = el.children().find(|c| c.is("get", NS_HTTP_UPLOAD))?;
    let put_url = put_el.attr("url")?.to_string();
    let get_url = get_el.attr("url")?.to_string();
    let headers: Vec<(String, String)> = put_el
        .children()
        .filter(|c| c.is("header", NS_HTTP_UPLOAD))
        .filter_map(|h| {
            let name = h.attr("name")?;
            Some((name.to_string(), h.text()))
        })
        .collect();
    Some(UploadSlot {
        put_url,
        get_url,
        headers,
    })
}

/// Разобрать ошибку слота (XEP-0363 §6).
///
/// Сервер возвращает `<not-acceptable/>` с `<file-too-large
/// xmlns='urn:xmpp:http:upload:0'/>` и `<max-file-size>`, либо
/// `<resource-constraint/>` с `<retry stamp='…'/>`, либо
/// `<forbidden/>` / `<not-allowed/>`.
pub fn parse_slot_error(el: &minidom::Element) -> UploadSlotError {
    // Проверяем file-too-large
    for child in el.children() {
        if child.is("file-too-large", NS_HTTP_UPLOAD) {
            let max_size = child
                .children()
                .find(|c| c.is("max-file-size", NS_HTTP_UPLOAD))
                .and_then(|m| m.text().trim().parse::<u64>().ok())
                .unwrap_or(0);
            return UploadSlotError::FileTooLarge { max_size };
        }
        if child.is("retry", NS_HTTP_UPLOAD) {
            let stamp = child.attr("stamp").map(|s| s.to_string());
            return UploadSlotError::Retry { stamp };
        }
    }

    // Определяем condition по stanzas-defined error element
    let condition = el
        .children()
        .find(|c| c.ns() == "urn:ietf:params:xml:ns:xmpp-stanzas" && c.name() != "text")
        .map(|c| c.name().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    // Текст ошибки
    let text = el
        .children()
        .find(|c| c.is("text", "urn:ietf:params:xml:ns:xmpp-stanzas"))
        .map(|t| t.text().trim().to_string())
        .unwrap_or_default();

    match condition.as_str() {
        "forbidden" | "not-allowed" => UploadSlotError::NotAllowed,
        _ => UploadSlotError::Other { condition, text },
    }
}

/// Максимальный размер файла из disco#info расширения HTTP Upload (XEP-0363 §3).
pub fn parse_max_file_size(el: &minidom::Element) -> Option<u64> {
    if el.is("x", "jabber:x:data") {
        for field in el.children() {
            if field.is("field", "jabber:x:data") && field.attr("var") == Some("max-file-size") {
                if let Some(v) = field.children().find(|c| c.is("value", "jabber:x:data")) {
                    return v.text().trim().parse::<u64>().ok();
                }
            }
        }
    }
    None
}

/// Определить, поддерживает ли сервис HTTP Upload, по ответу disco#info.
pub fn is_http_upload_service(el: &minidom::Element) -> bool {
    el.children()
        .any(|c| c.is("feature", NS_DISCO_INFO) && c.attr("var") == Some(NS_HTTP_UPLOAD))
}

/// Определить, является ли элемент disco#items компонентом `store/file`.
pub fn is_store_file_component(el: &minidom::Element) -> bool {
    el.is("item", NS_DISCO_ITEMS)
        && el.attr("category") == Some("store")
        && el.attr("type") == Some("file")
}

/// Извлечь JID из элемента disco#items `<item jid='...'/>`.
pub fn item_jid(el: &minidom::Element) -> Option<Jid> {
    let s = el.attr("jid")?;
    s.parse::<Jid>().ok()
}

/// Сколько disco#info-зондов выпускаем на поиски компонента.
///
/// Потолок задан XEP-0030 §6.2: «the requesting application SHOULD NOT send
/// follow-up requests to all items associated with an entity if the list of
/// such items is long». Сервер вправе вывалить в disco#items пару десятков
/// комнат — обзванивать их запрещено, берём правдоподобных и немного.
pub const MAX_UPLOAD_PROBES: usize = 8;

/// Кандидаты в HTTP Upload-компоненты из ответа disco#items, по убыванию
/// правдоподобия.
///
/// Здесь список, а не фильтр, и вот почему. XEP-0363 §3 обязывает сущность
/// заявлять поддержку только в disco#info (`<feature
/// var='urn:xmpp:http:upload:0'/>`), а сервер — лишь «SHOULD include any
/// known entities ... into its service discovery items». Канонический пример
/// XEP отдаёт в items `<item jid='upload.montague.tld' name='HTTP File
/// Upload'/>` — без category/type; `category='store' type='file'` в той же
/// спецификации появляется как `<identity/>` ответа disco#info, то есть
/// признак относится к другому запросу. На практике: Metronome/Prosody
/// (mod_http_upload) отвечают только на disco#info и в items себя не пишут
/// вовсе, ejabberd (mod_disco) отдаёт sub-host одним `jid`. Прежний признак
/// `category='store' && type='file'`, приложенный к disco#items, не находил
/// компонент почти ни на одном сервере — отсюда «upload service discovery
/// failed» там, где другие клиенты молча передают.
///
/// Поэтому кандидатов ранжируем, а подтверждает их уже вызывающая сторона —
/// disco#info по feature из §3.
pub fn upload_candidates(items: &minidom::Element, server: &str) -> Vec<Jid> {
    let mut ranked: Vec<(u8, Jid)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    for child in items.children() {
        let Some(jid) = item_jid(child) else { continue };
        // Собственный сервер — не кандидат: спрашивать у него про upload
        // бесполезно, он либо перечислит компонент, либо нет.
        if jid.to_bare().to_string() == server {
            continue;
        }
        let bare = jid.to_bare().to_string();
        if seen.contains(&bare) {
            continue;
        }
        seen.push(bare);
        // `name` сервер даёт по-английски и в любом регистре; jid говорящий
        // не хуже (`upload.example.org`, `files.example.org`).
        let hay = format!(
            "{} {}",
            jid.to_string(),
            child.attr("name").unwrap_or_default()
        )
        .to_lowercase();
        let rank = if is_store_file_component(child) {
            0
        } else if hay.contains("upload") {
            1
        } else if hay.contains("file") {
            3
        } else {
            4
        };
        ranked.push((rank, jid));
    }

    // Компонент, которого сервер в items не показал (Prosody/Metronome), всё
    // ещё обязан отвечать на disco#info по типовому имени.
    for name in [format!("upload.{server}"), format!("file.upload.{server}")] {
        if let Ok(jid) = name.parse::<Jid>() {
            if !seen.contains(&jid.to_bare().to_string()) {
                seen.push(jid.to_bare().to_string());
                ranked.push((2, jid));
            }
        }
    }

    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, jid)| jid).take(MAX_UPLOAD_PROBES).collect()
}

/// Построить XML <x xmlns='jabber:x:oob'> для Out-of-Band Data (XEP-0066 §3.1).
pub fn build_oob_xml(url: &str) -> String {
    format!(r#"<x xmlns='{ns}'><url>{url}</url></x>"#, ns = NS_OOB)
}

// ---------------------------------------------------------------------------
// IBB helpers
// ---------------------------------------------------------------------------

/// XEP-0047 §5 «Usage Guidelines»: «It is RECOMMENDED to use a 'block-size'
/// of 4096».
pub const IBB_RECOMMENDED_BLOCK_SIZE: u16 = 4096;

/// С чем выходить в `<open/>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IbbStart {
    pub block_size: u16,
}

/// Пускать ли IBB и каким блоком — три решения, и все три принимает
/// `[account.upload]`: интерфейс про них не знает и угадывать не должен.
/// Причина отказа называется ключом конфига, чтобы его нашли, а не искали.
pub fn ibb_start(
    config: &crate::config::UploadConfig,
    len: u64,
) -> Result<IbbStart, String> {
    if !config.ibb_enabled {
        return Err(
            "IBB is disabled in config ([account.upload].ibb_enabled = false)".into(),
        );
    }
    // Ноль в конфиге значит «без лимита» (см. объявление поля).
    if config.ibb_max_size > 0 && len > config.ibb_max_size {
        return Err(format!(
            "File is {len} bytes, over [account.upload].ibb_max_size = {} bytes; \
             raise the limit or use HTTP Upload",
            config.ibb_max_size
        ));
    }
    // Нулевой блок — не блок: `chunk_data` зовёт `chunks(0)`, что в Rust
    // паникует, а 'block-size' по XEP-0047 §2.1 к тому же обязательное число
    // байт в чанке. Верхнюю границу (65535) гарантирует сам тип `u16`.
    let block_size = if config.ibb_block_size == 0 {
        IBB_RECOMMENDED_BLOCK_SIZE
    } else {
        config.ibb_block_size
    };
    Ok(IbbStart { block_size })
}

/// Разбить данные на чанки по block_size.
pub fn chunk_data(data: &[u8], block_size: usize) -> Vec<Vec<u8>> {
    data.chunks(block_size).map(|c| c.to_vec()).collect()
}

/// Построить уникальный sid для IBB-сессии.
pub fn new_ibb_sid(counter: &std::sync::atomic::AtomicU64) -> String {
    let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("ibb-{n}")
}

/// Построить XML `<open>` для IBB (XEP-0047 §4).
pub fn build_ibb_open_xml(sid: &str, block_size: u16) -> String {
    format!(
        r#"<open xmlns='{ns}' block-size='{bs}' sid='{sid}' stanza='iq'/>"#,
        ns = NS_IBB,
        bs = block_size,
        sid = sid,
    )
}

/// Построить XML `<data>` для IBB (XEP-0047 §5).
/// `data` — raw bytes; base64-кодирование внутри.
pub fn build_ibb_data_xml(sid: &str, seq: u16, data: &[u8]) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    format!(
        r#"<data xmlns='{ns}' seq='{seq}' sid='{sid}'>{encoded}</data>"#,
        ns = NS_IBB,
        seq = seq,
        sid = sid,
    )
}

/// Построить XML `<close>` для IBB (XEP-0047 §5).
pub fn build_ibb_close_xml(sid: &str) -> String {
    format!(
        r#"<close xmlns='{ns}' sid='{sid}'/>"#,
        ns = NS_IBB,
        sid = sid,
    )
}

/// Состояние исходящей IBB-сессии.
#[derive(Debug)]
pub struct OutgoingIbb {
    pub peer: Jid,
    pub filename: String,
    /// Pre-chunked raw data (before base64).
    pub chunks: Vec<Vec<u8>>,
    /// Следующий seq для отправки.
    pub next_seq: u16,
    /// Общее количество чанков.
    pub total_chunks: usize,
}

/// IBB Open, ожидающий подтверждения.
#[derive(Debug)]
pub struct PendingIbbOpen {
    pub peer: Jid,
    pub data: Vec<u8>,
    pub filename: String,
    pub block_size: u16,
    pub sid: String,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- URL encoding ---

    #[test]
    fn test_urlencoding_ascii_only() {
        assert_eq!(urlencoding("hello.txt"), "hello.txt");
    }

    #[test]
    fn test_urlencoding_spaces() {
        assert_eq!(urlencoding("my file.jpg"), "my%20file.jpg");
    }

    #[test]
    fn test_urlencoding_unicode() {
        assert_eq!(urlencoding("très cool.jpg"), "tr%C3%A8s%20cool.jpg");
    }

    // --- Slot request ---

    #[test]
    fn test_build_slot_request() {
        let xml = build_slot_request("test.txt", 1234, "text/plain");
        assert!(xml.contains("urn:xmpp:http:upload:0"));
        assert!(xml.contains("size='1234'"));
        assert!(xml.contains("content-type='text/plain'"));
        assert!(xml.contains("filename='test.txt'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_build_slot_request_unicode() {
        let xml = build_slot_request("très cool.jpg", 23456, "image/jpeg");
        assert!(xml.contains("filename='tr%C3%A8s%20cool.jpg'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    // --- Slot response ---

    #[test]
    fn test_parse_slot_response() {
        let xml = r#"<slot xmlns='urn:xmpp:http:upload:0'>
  <put url='https://upload.example.org/file.jpg'>
    <header name='Authorization'>Basic xyz</header>
  </put>
  <get url='https://download.example.org/file.jpg'/>
</slot>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let slot = parse_slot_response(&elem).expect("should parse");
        assert_eq!(slot.put_url, "https://upload.example.org/file.jpg");
        assert_eq!(slot.get_url, "https://download.example.org/file.jpg");
        assert_eq!(slot.headers.len(), 1);
        assert_eq!(
            slot.headers[0],
            ("Authorization".into(), "Basic xyz".into())
        );
    }

    #[test]
    fn test_parse_slot_response_no_headers() {
        let xml = r#"<slot xmlns='urn:xmpp:http:upload:0'>
  <put url='https://upload.example.org/file'/>
  <get url='https://download.example.org/file'/>
</slot>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let slot = parse_slot_response(&elem).expect("should parse");
        assert!(slot.headers.is_empty());
    }

    #[test]
    fn test_parse_slot_response_wrong_ns() {
        let xml = r#"<slot xmlns='urn:xmpp:wrong'>...</slot>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(parse_slot_response(&elem).is_none());
    }

    // --- Slot error parsing ---

    #[test]
    fn test_parse_slot_error_file_too_large() {
        let xml = r#"<error xmlns='urn:ietf:params:xml:ns:xmpp-stanzas' type='modify'>
  <not-acceptable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
  <file-too-large xmlns='urn:xmpp:http:upload:0'>
    <max-file-size>5242880</max-file-size>
  </file-too-large>
</error>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        match parse_slot_error(&elem) {
            UploadSlotError::FileTooLarge { max_size } => assert_eq!(max_size, 5242880),
            other => panic!("expected FileTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_slot_error_retry() {
        let xml = r#"<error xmlns='urn:ietf:params:xml:ns:xmpp-stanzas' type='wait'>
  <resource-constraint xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
  <retry xmlns='urn:xmpp:http:upload:0' stamp='2025-06-17T12:00:00Z'/>
</error>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        match parse_slot_error(&elem) {
            UploadSlotError::Retry { stamp } => {
                assert_eq!(stamp, Some("2025-06-17T12:00:00Z".into()))
            }
            other => panic!("expected Retry, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_slot_error_forbidden() {
        let xml = r#"<error xmlns='urn:ietf:params:xml:ns:xmpp-stanzas' type='auth'>
  <forbidden xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
  <text xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'>Upload quota exceeded</text>
</error>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        match parse_slot_error(&elem) {
            UploadSlotError::NotAllowed => {}
            other => panic!("expected NotAllowed, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_slot_error_not_allowed() {
        let xml = r#"<error xmlns='urn:ietf:params:xml:ns:xmpp-stanzas' type='cancel'>
  <not-allowed xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
</error>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        match parse_slot_error(&elem) {
            UploadSlotError::NotAllowed => {}
            other => panic!("expected NotAllowed, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_slot_error_other() {
        let xml = r#"<error xmlns='urn:ietf:params:xml:ns:xmpp-stanzas' type='cancel'>
  <service-unavailable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
</error>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        match parse_slot_error(&elem) {
            UploadSlotError::Other { condition, .. } => {
                assert_eq!(condition, "service-unavailable")
            }
            other => panic!("expected Other, got {other:?}"),
        }
    }

    // --- Max file size parsing ---

    #[test]
    fn test_parse_max_file_size() {
        let xml = r#"<x type='result' xmlns='jabber:x:data'>
  <field var='FORM_TYPE' type='hidden'>
    <value>urn:xmpp:http:upload:0</value>
  </field>
  <field var='max-file-size'>
    <value>5242880</value>
  </field>
</x>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert_eq!(parse_max_file_size(&elem), Some(5242880));
    }

    #[test]
    fn test_parse_max_file_size_missing() {
        let xml = r#"<x type='result' xmlns='jabber:x:data'>
  <field var='FORM_TYPE'>
    <value>urn:xmpp:http:upload:0</value>
  </field>
</x>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert_eq!(parse_max_file_size(&elem), None);
    }

    // --- Disco helpers ---

    #[test]
    fn test_is_http_upload_service() {
        let xml = r#"<query xmlns='http://jabber.org/protocol/disco#info'>
  <feature var='urn:xmpp:http:upload:0'/>
  <feature var='http://jabber.org/protocol/disco#info'/>
</query>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(is_http_upload_service(&elem));
    }

    #[test]
    fn test_is_not_http_upload_service() {
        let xml = r#"<query xmlns='http://jabber.org/protocol/disco#info'>
  <feature var='http://jabber.org/protocol/disco#info'/>
</query>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(!is_http_upload_service(&elem));
    }

    #[test]
    fn test_is_store_file_component() {
        let xml = r#"<item xmlns='http://jabber.org/protocol/disco#items' jid='upload.example.org' name='HTTP File Upload'
            category='store' type='file'/>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(is_store_file_component(&elem));
    }

    #[test]
    fn test_is_not_store_file_other_category() {
        let xml = r#"<item xmlns='http://jabber.org/protocol/disco#items' jid='conference.example.org' name='Chat Rooms'
            category='conference' type='text'/>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        assert!(!is_store_file_component(&elem));
    }

    #[test]
    fn test_item_jid() {
        let xml =
            r#"<item xmlns='http://jabber.org/protocol/disco#items' jid='upload.example.org'/>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let jid = item_jid(&elem).expect("should parse JID");
        assert_eq!(jid.to_string(), "upload.example.org");
    }

    // --- OOB ---

    #[test]
    fn test_build_oob_xml() {
        let xml = build_oob_xml("https://download.example.org/file.jpg");
        assert!(xml.contains("jabber:x:oob"));
        assert!(xml.contains("https://download.example.org/file.jpg"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
        let elem = elem.unwrap();
        assert_eq!(elem.name(), "x");
        assert_eq!(elem.ns(), "jabber:x:oob");
        let url = elem
            .children()
            .find(|c| c.is("url", "jabber:x:oob"))
            .expect("should have <url> child");
        assert_eq!(url.text(), "https://download.example.org/file.jpg");
    }

    // --- UploadSlotError Display ---

    #[test]
    fn test_upload_slot_error_display() {
        let err = UploadSlotError::FileTooLarge {
            max_size: 5_242_880,
        };
        let s = err.to_string();
        assert!(s.contains("5 MiB"));
        assert!(s.contains("5242880"));

        let err = UploadSlotError::FileTooLarge { max_size: 500 };
        let s = err.to_string();
        assert!(s.contains("500 bytes"));

        let err = UploadSlotError::FileTooLarge { max_size: 2048 };
        let s = err.to_string();
        assert!(s.contains("2 KiB"));

        let err = UploadSlotError::FileTooLarge { max_size: 0 };
        let s = err.to_string();
        assert!(
            s.contains("server did not provide a size limit"),
            "zero max_size should show generic message, got: {s}"
        );

        let err = UploadSlotError::Retry {
            stamp: Some("2025-06-17T12:00:00Z".into()),
        };
        assert_eq!(
            err.to_string(),
            "Server busy, retry after 2025-06-17T12:00:00Z"
        );

        let err = UploadSlotError::NotAllowed {};
        assert_eq!(err.to_string(), "Upload not allowed");

        let err = UploadSlotError::Other {
            condition: "service-unavailable".into(),
            text: "".into(),
        };
        assert_eq!(err.to_string(), "service-unavailable");

        let err = UploadSlotError::Other {
            condition: "service-unavailable".into(),
            text: "Try again later".into(),
        };
        assert_eq!(err.to_string(), "service-unavailable: Try again later");
    }

    // --- FtState ---

    #[test]
    fn test_ft_state_new() {
        let state = FtState::new();
        assert!(!state.has_upload_service());
        assert!(state.pending_slots.is_empty());
        assert!(state.ibb_sessions.is_empty());
        assert!(!state.discovery_in_flight);
    }

    // --- Chunk data ---

    #[test]
    fn test_chunk_data_exact() {
        let data = vec![0u8; 4096];
        let chunks = chunk_data(&data, 4096);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len(), 4096);
    }

    #[test]
    fn test_chunk_data_partial() {
        let data = vec![0u8; 5000];
        let chunks = chunk_data(&data, 4096);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 4096);
        assert_eq!(chunks[1].len(), 904);
    }

    #[test]
    fn test_chunk_data_empty() {
        let data: Vec<u8> = vec![];
        let chunks = chunk_data(&data, 4096);
        assert!(chunks.is_empty());
    }

    #[test]
    fn test_new_ibb_sid() {
        let counter = std::sync::atomic::AtomicU64::new(0);
        let a = new_ibb_sid(&counter);
        let b = new_ibb_sid(&counter);
        assert!(a.starts_with("ibb-"));
        assert_ne!(a, b);
    }

    // --- IBB XML builders ---

    #[test]
    fn test_build_ibb_open_xml() {
        let xml = build_ibb_open_xml("test-sid-123", 4096);
        assert!(xml.contains("http://jabber.org/protocol/ibb"));
        assert!(xml.contains("block-size='4096'"));
        assert!(xml.contains("sid='test-sid-123'"));
        assert!(xml.contains("stanza='iq'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_build_ibb_open_xml_custom_block_size() {
        let xml = build_ibb_open_xml("s", 8192);
        assert!(xml.contains("block-size='8192'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_build_ibb_data_xml() {
        let data = b"hello world";
        let xml = build_ibb_data_xml("sid-1", 0, data);
        assert!(xml.contains("http://jabber.org/protocol/ibb"));
        assert!(xml.contains("seq='0'"));
        assert!(xml.contains("sid='sid-1'"));
        // base64 of "hello world"
        assert!(xml.contains("aGVsbG8gd29ybGQ="));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_build_ibb_data_xml_seq_wrap() {
        let data = b"test";
        let xml = build_ibb_data_xml("s", 65535, data);
        assert!(xml.contains("seq='65535'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_build_ibb_data_xml_binary() {
        let data: Vec<u8> = (0..=255).collect();
        let xml = build_ibb_data_xml("s", 1, &data);
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
        // Проверяем, что base64-декодирование даёт исходные байты
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
        assert!(xml.contains(&encoded));
    }

    #[test]
    fn test_build_ibb_close_xml() {
        let xml = build_ibb_close_xml("test-sid");
        assert!(xml.contains("http://jabber.org/protocol/ibb"));
        assert!(xml.contains("sid='test-sid'"));
        assert!(xml.contains("close"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_ibb_roundtrip_open_close() {
        // Полный цикл: open → data → close XML валиден
        let open = build_ibb_open_xml("rt", 4096);
        let data_xml = build_ibb_data_xml("rt", 0, b"payload");
        let close = build_ibb_close_xml("rt");
        assert!(open.parse::<minidom::Element>().is_ok());
        assert!(data_xml.parse::<minidom::Element>().is_ok());
        assert!(close.parse::<minidom::Element>().is_ok());
    }
}
