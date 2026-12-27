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
    /// S5B: disco-цепочка нашла прокси (XEP-0065 §3.2) — адрес готов.
    S5bProxyDiscovered { jid: String, host: String, port: u16 },
    /// S5B: прокси не найден (кандидаты исчерпаны или домен молчит).
    S5bProxyNotFound { error: String },
    /// S5B: offer принят — пир уже сидит в сокете прокси (§6.7.3).
    S5bOfferAccepted { sid: String, peer: Jid, used: String },
    /// S5B: activate подтверждён — туннель открыт, льём байты (§6.7.5).
    S5bActivated { sid: String },
    /// S5B: исходящая передача завершена.
    S5bSent { sid: String, peer: Jid, bytes: u64 },
    /// S5B: передача не состоялась; step — где встали (discovery/offer/
    /// socks/activate/write/recv).
    S5bFailed { sid: Option<String>, step: String, error: String },
    /// S5B: входящая сессия принята политикой, ждём CONNECT прокси.
    S5bRecvStarted { sid: String, from: Jid },
    /// S5B: входящий файл сохранён.
    S5bRecvComplete { sid: String, from: Jid, path: String, bytes: u64 },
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
        /// Активный S5B-прокси (`jid host:port`) или None.
        s5b_proxy: Option<String>,
    },
}

/// Команда файлообмена для XmppCommand.
#[derive(Debug)]
pub enum FtCommand {
    /// Запросить слот HTTP Upload по пути: файл читает соединение, не GUI.
    /// GUI объявляет размер по metadata — отказ сверх локального капа наступает
    /// до чтения; читатель перечитывает metadata сам, ибо файл между этими
    /// двумя моментами мог измениться, а слот обязан запрашиваться для
    /// фактических байтов (Ш27 — GUI не держит файл, GUI называет путь).
    RequestSlotPath {
        id: String,
        filename: String,
        file_size: u64,
        mime_type: String,
        path: std::path::PathBuf,
        /// Кому отправить GET-ссылку после успешной загрузки — GUI знает цель,
        /// соединение узнаёт файл.
        peer: Option<Jid>,
    },
    /// IBB: отправить файл по пути — читает соединение, не GUI
    /// (см. `RequestSlotPath`).
    IbbSendPath {
        peer: Jid,
        filename: String,
        path: std::path::PathBuf,
    },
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
    /// IBB: отправить файл. Размер блока выбирает `[account.upload]`, а не
    /// тот, кто команду послал (см. `ibb_start`).
    IbbSend {
        peer: Jid,
        data: Vec<u8>,
        filename: String,
    },
    /// S5B: отправить файл через SOCKS5-прокси по пути (XEP-0065) — читает
    /// соединение, не GUI (см. `RequestSlotPath`).
    S5bSendPath {
        peer: Jid,
        filename: String,
        path: std::path::PathBuf,
    },
    /// S5B: отправить готовые байты (мелочь и тесты).
    S5bSend {
        peer: Jid,
        filename: String,
        data: std::sync::Arc<Vec<u8>>,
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

/// Исходящий S5B-offer в ожидании result'а пира: маршрут нужен машине по
/// iq id, а сам файл держит фоновая задача — state передаёт только id.
#[derive(Debug)]
pub struct PendingS5bOffer {
    pub sid: String,
    pub peer: Jid,
    /// Кому именно ушёл offer — DST.ADDR считается от этого написания `to`
    /// (slixmpp: инициатор хеширует `to` как написал, responder — как видел).
    pub target_written: String,
    pub filename: String,
    /// Прокси, чей streamhost подставлен в offer (activate адресуют ему).
    pub proxy_jid: String,
    pub proxy_host: String,
    pub proxy_port: u16,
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
    /// `account.network.tls_pins` — HTTPS PUT доверяет только этим
    /// отпечаткам; пустой список оставляет политике reqwest решать по
    /// системным корням (см. `tofu::PinTrustCertVerifier`).
    pub upload_tls_pins: Vec<String>,
    /// S5B: JID прокси → host:port из IQ-get компонента (§3.2 — disco его
    /// не отдаёт, только сам компонент).
    pub s5b_proxies: HashMap<String, (String, u16)>,
    /// S5B: выбранный прокси (jid, host, port) до первого сбоя.
    pub s5b_proxy: Option<(String, String, u16)>,
    /// S5B: ручной выбор `/ft s5b-proxy <jid>` — важнее автоматического.
    pub s5b_override: Option<String>,
    /// S5B: discovery уже запущен (не дублировать, как upload-флаг).
    pub s5b_discovery_in_flight: bool,
    /// S5B: id disco#items-запроса домену.
    pub s5b_items_id: Option<String>,
    /// S5B: disco#info-зонды кандидатов: iq id → JID кандидата.
    pub s5b_probes: HashMap<String, Jid>,
    /// S5B: IQ-get адреса прокси в полёте: iq id → JID прокси.
    pub s5b_addr_probes: HashMap<String, Jid>,
    /// S5B: offer'ы в ожидании result'а пира: iq id → маршрут.
    pub s5b_offers: HashMap<String, PendingS5bOffer>,
    /// S5B: полные JID'ы этой сессии (bound_jid) — DST.ADDR (§6.7) считается
    /// от них, а не от голого `account.jid`: сервер подписывает станцию
    /// полным JID'ом, и любая иная форма даёт несовпадение хешей.
    pub s5b_local_full: Option<String>,
    /// S5B: отправки, вставшие в очередь до обнаружения прокси; draining —
    /// по событию S5bProxyDiscovered.
    pub s5b_queue: Vec<(Jid, String, std::sync::Arc<Vec<u8>>)>,
    /// Счётчик id машины S5B: один на все префиксы (`s5bdisc-`/`s5bprobe-`/
    /// `s5baddr-`/sid), чтобы два источника id не могли столкнуться.
    pub s5b_seq: u64,
    /// Последняя причина провала — ею объясняем отказ, а не молчим.
    pub s5b_last_error: Option<String>,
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
            upload_tls_pins: Vec::new(),
            s5b_proxies: HashMap::new(),
            s5b_proxy: None,
            s5b_override: None,
            s5b_discovery_in_flight: false,
            s5b_items_id: None,
            s5b_probes: HashMap::new(),
            s5b_addr_probes: HashMap::new(),
            s5b_offers: HashMap::new(),
            s5b_local_full: None,
            s5b_queue: Vec::new(),
            s5b_seq: 0,
            s5b_last_error: None,
        }
    }

    /// Новый sid S5B-сессии из общего счётчика (пересечений с `ibb-*` и
    /// `upload-*` нет по построению).
    pub fn next_s5b_sid(&mut self) -> String {
        let n = self.s5b_seq;
        self.s5b_seq += 1;
        crate::xep_0065::new_s5b_sid(n)
    }

    /// id disco-запроса машины S5B: `kind` — `disc` (items домену), `probe`
    /// (info кандидату) или `addr` (query прокси); по префиксу роутер
    /// опознаёт ответ.
    pub fn next_s5b_probe_id(&mut self, kind: &str) -> String {
        let n = self.s5b_seq;
        self.s5b_seq += 1;
        format!("s5b{kind}-{n}")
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

/// Экранирование XML-подстановки, взятой из чужих данных.
///
/// Работает и в позиции атрибута, и в позиции текста: `&`, `<` и `>` обязаны
/// быть экранированы там и там, а `'` с `"` лишними в тексте не бывают —
/// парсер раскодирует их обратно, и round-trip сохраняется.
///
/// Имя файла уходит в станзу как есть (см. `build_slot_request`), а приходит из
/// FS, где законен и `&`, и `<`, и кавычка. Атрибут ограничен одинарными
/// кавычками, поэтому экранируется и `'` — иначе станза перестаёт собираться.
fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Построить XML slot-запроса (XEP-0363 §4).
///
/// Имя файла — сырое, каким его видит человек: XEP показывает запрос с
/// `filename='très cool.jpg'` буквально, а percent-encoding §4 требует от
/// URL-адреса, то есть от сервера, который эти URL строит. Прежний
/// percent-encode на этом месте возвращал серверу другое имя (и просил положить
/// в архив файл с именем вида `tr%C3%A8s%20cool.jpg`), а сервер, который всё же
/// вставил имя в URL сырым, кодировал его второй раз. Экранируется только
/// синтаксис XML — и оба строковых атрибута, а не один: MIME выбирается по
/// расширению, расширение берётся из того же чужого имени файла, так что
/// кавычка в `content-type` стоит ровно тех же усилий, что и в `filename`, а
/// закрывает она атрибут и дописывает рядом чужой. Размер — точный в байтах.
pub fn build_slot_request(filename: &str, file_size: u64, mime_type: &str) -> String {
    let escaped = xml_escape_attr(filename);
    let mime = xml_escape_attr(mime_type);
    format!(
        r#"<request xmlns='{ns}'
    filename='{escaped}'
    size='{size}'
    content-type='{mime}'/>"#,
        ns = NS_HTTP_UPLOAD,
        escaped = escaped,
        size = file_size,
        mime = mime,
    )
}

/// Имена заголовков, которым XEP-0363 §4 разрешает попасть в PUT.
const ALLOWED_PUT_HEADERS: [&str; 3] = ["authorization", "cookie", "expires"];

/// Заголовки PUT из ответа слота.
///
/// Сервер вправе прислать что угодно, а §4 требует взять из ответа ровно
/// Authorization, Cookie и Expires («Other header names MUST be ignored by the
/// requesting entity and MUST NOT be included in the HTTP request») и вырезать
/// переводы строк из имён и значений (§8). Порядок: сначала вырезание переводов
/// (§8), потом сверка с списком (§4) — иначе имя, испорченное переводом строки,
/// не будет распознано вообще. Наружу имя отдаётся подстриженным: `HeaderName` с
/// обрамляющим пробелом невалиден, и `reqwest` такой заголовок молча выбрасывает.
/// Регистр имени не значим, порядок нескольких значений одного имени сохраняется,
/// дубликаты не сливаются. Пустое имя — заголовка не бывает, такой выбрасываем.
pub fn put_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name: String = name.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            let name = name.trim();
            if name.is_empty() || !ALLOWED_PUT_HEADERS.contains(&name.to_ascii_lowercase().as_str())
            {
                return None;
            }
            let value: String = value.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            Some((name.to_string(), value))
        })
        .collect()
}

/// Адрес PUT-слота: куда именно мы готовы отправить тело файла (XEP-0363 §4).
///
/// `put` URL приходит от компонента каким тот захотел, а PUT мы до сих пор
/// отправляли на любой адрес, который умел разобрать `reqwest`. Разница между
/// «ссылкой для человека» и «адресом, куда уезжает файл» в том, что второй ещё и
/// получает тело: слот на `http://169.254.169.254/…` — это запрос метаданных
/// облака с нашим файлом в теле, слот на `http://10.0.0.7:8080/` — файл внутри
/// внутренней сети, доставленный руками пользователя, который доверяет своему
/// XMPP-серверу. Компонент, которому мы верим ровно настолько, чтобы взять у
/// него слот, — не тот, кому мы верим настолько, чтобы отдать файл.
///
/// Правила: `https` — любой хост; `http` — только loopback (стенд, локальный
/// компонент, имена `.localhost`, которые не уезжают с машины по RFC 6761);
/// прочие схемы — отказ. Зарезервированные адреса (169.254.0.0/16, 0.0.0.0/8,
/// fe80::/10, «незаданный») не принимаются и под `https`: шифрование не отменяет,
/// что адрес зарезервирован не для файлов.
///
/// Чего эти правила НЕ закрывают — и не делают вида, что закрыли: DNS
/// rebinding. Имя `upload.example.org` резолвится уже после проверки и на второй
/// попытке может указать на 169.254.169.254. Лечится это привязкой резолва
/// (пины, как `tls_pins` для TLS), а не строчкой в этой функции, и остаётся
/// известной дырой, а не «закрыто».
pub fn slot_target(raw: &str) -> Result<reqwest::Url, SlotReject> {
    let url = reqwest::Url::parse(raw).map_err(|_| SlotReject::Unparsable)?;
    // Схема раньше хоста: у `file:///etc/passwd` хост пуст, и проверка хоста
    // выдала бы «хоста нет» там, где настоящий ответ — «так файлы не шлют».
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(SlotReject::UnsupportedScheme(scheme.to_string()));
    }
    // Пустой хост парсер WHATWG у http/https не столько пропускает, сколько
    // ПЕРЕВОРАЧИВАЕТ: «https:///put/a.png» разворачивается в «https://put/a.png»
    // — первый сегмент пути становится хостом (замер Red-прогона). Отсекаем до
    // того, как этот хост вообще появится, иначе PUT уйдёт туда, где в станции
    // никто не обещал.
    if empty_authority(raw) {
        return Err(SlotReject::EmptyHost);
    }
    let host = url.host_str().unwrap_or_default();
    if host.is_empty() {
        return Err(SlotReject::EmptyHost);
    }
    if scheme == "http" && !loopback_host(host) {
        return Err(SlotReject::PlainHttp(host.to_string()));
    }
    // Именованный хост проверяется только по схеме: резолвится он будет после
    // этой проверки (см. docs про DNS rebinding), а литеральный IP врать не
    // умеет — его разбираем целиком.
    if let Some(ip) = host_ip(host) {
        if reserved_address(ip) {
            return Err(SlotReject::ReservedAddress(host.to_string()));
        }
    }
    Ok(url)
}

/// Хост как адрес. Скобки обязательны: `Url::host_str()` отдаёт IPv6 так, как он
/// выглядит в сериализованной строке — `[::1]`, а `IpAddr::from_str` их не
/// принимает, и без снятия `[fe80::1]` тихо проходил бы как «не адрес».
fn host_ip(host: &str) -> Option<std::net::IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

/// Есть ли у адреса авторитет (`//хост`). Смотрим исходную строку, а не разбор:
/// при пустом авторитете `Url` не отказывает, а берёт хост из первого сегмента
/// пути — «https:///put/a.png» становится «https://put/a.png» и PUT уезжает в
/// хост, которого в станции не было.
fn empty_authority(raw: &str) -> bool {
    match raw.split_once("://") {
        Some((_, rest)) => matches!(rest.chars().next(), None | Some('/' | '?' | '#')),
        None => true,
    }
}

/// Локален ли хост настолько, что `http` до него ничего не несёт через сеть.
fn loopback_host(host: &str) -> bool {
    if let Some(ip) = host_ip(host) {
        return ip.is_loopback();
    }
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost")
}

/// Адреса, которым не отдают файлы ни при каком шифровании.
fn reserved_address(ip: std::net::IpAddr) -> bool {
    match ip {
        // 169.254.0.0/16 — агент метаданных облака; 0.0.0.0/8 — «эта сеть».
        std::net::IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[0] == 0,
        // fe80::/10 — линк-локальная зона: сосед по каналу, не файл-сервер.
        std::net::IpAddr::V6(v6) => v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

impl std::error::Error for SlotReject {}

/// Почему PUT на адрес слота не уйдёт (см. [`slot_target`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotReject {
    /// Адрес не разбирается как URL вообще.
    Unparsable,
    /// Схема, по которой тело файла не возят (`file:`, `ftp:`, `gopher:` …).
    UnsupportedScheme(String),
    /// Хоста в адресе нет (`https:///put`).
    EmptyHost,
    /// `http://` вне loopback — файл идёт открытым текстом через весь маршрут.
    PlainHttp(String),
    /// Зарезервированный адрес: метаданные облака, линк-локальная зона,
    /// «незаданный».
    ReservedAddress(String),
}

impl std::fmt::Display for SlotReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlotReject::Unparsable => write!(f, "адрес слота не разбирается как URL"),
            SlotReject::UnsupportedScheme(scheme) => {
                write!(f, "схема `{scheme}` не годится для PUT: нужен http или https")
            }
            SlotReject::EmptyHost => write!(f, "в адресе слота нет хоста"),
            SlotReject::PlainHttp(host) => {
                write!(f, "http:// на `{host}` вне loopback: файл ушёл бы открытым текстом")
            }
            SlotReject::ReservedAddress(host) => write!(
                f,
                "адрес слота `{host}` зарезервирован (метаданные, линк-локальная зона \
                 или «незаданный»)"
            ),
        }
    }
}

/// Строка ошибки HTTP-запроса загрузки: URL и вся цепочка причин.
///
/// `Display` у `reqwest::Error` односложен — «error sending request for url
/// (…)»; настоящий виновник (отвергнутый сертификат, не разрешился DNS, сервер
/// сбросил соединение) живёт в `source()`. Без цепочки пользователь получает
/// ровно ту строку, с которой пришёл в тикет.
///
/// Два порядка, которые легко перепутать. Элемент, повторяющий URL, сворачивается
/// в `url (…)`: адрес слота длиннее самого сообщения, а в строке он уже напечатан
/// в префиксе (прогон на ejabberd 2026-12-22 оставил после усечения только адрес —
/// причина не влезла). Обрезается голова, а не хвост: корневая причина — последний
/// элемент цепочки, обрезать её с той стороны, что не даёт ничего, кроме тишины.
pub fn http_error_text(
    url: &str,
    err: &(dyn std::error::Error + Send + Sync + 'static),
) -> String {
    const LIMIT: usize = 200;
    let mut parts: Vec<String> = Vec::new();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        let text = collapse_url(&e.to_string(), url);
        if !text.trim().is_empty() && !parts.contains(&text) {
            parts.push(text);
        }
        cur = e.source();
    }
    if parts.is_empty() {
        parts.push("причина не названа".to_string());
    }
    let mut body = parts.join(" ← ");
    let len = body.chars().count();
    if len > LIMIT {
        body = format!("…{}", body.chars().skip(len - LIMIT).collect::<String>());
    }
    format!("PUT {url}: {body}")
}

/// Заменяет URL, вписанный внутрь сообщения об ошибке, на `…`.
///
/// `reqwest` пересказывает адрес сам, причём в своей нормализации (кириллица
/// уже процентно-закодирована), так что сравнение со строкой слота не работает:
/// режем по скобке, в которую адрес упакован.
fn collapse_url(message: &str, url: &str) -> String {
    if message.contains(url) {
        return message.replace(url, "…");
    }
    match message.split_once("url (") {
        Some((head, tail)) => match tail.rfind(')') {
            Some(close) => format!("{}url (…){}", head, &tail[close + 1..]),
            None => format!("{head}url (…)"),
        },
        None => message.to_string(),
    }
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

/// Ошибка слота (XEP-0363 §6) из разобранного `<error/>` пришедшей станции.
///
/// Сервер возвращает `<not-acceptable/>` с `<file-too-large
/// xmlns='urn:xmpp:http:upload:0'/>` и `<max-file-size>`, либо
/// `<resource-constraint/>` с `<retry stamp='…'/>`, либо `<forbidden/>` /
/// `<not-allowed/>`. Разбирается `StanzaError`, а не элемент: с провода
/// `Iq::Error.payload` — эхо нашего запроса либо ничего (RFC 6120 §8.3.1:
/// сервер «MAY include» запрос, получатель «MUST NOT rely on this»), поэтому
/// сырого `<error/>` у транспорта нет и быть не может. Прикладное условие
/// XEP-0363 парсер складывает в `StanzaError::other`.
pub fn slot_error_from_stanza(
    error: &xmpp_parsers::stanza_error::StanzaError,
) -> UploadSlotError {
    if let Some(el) = &error.other {
        if el.is("file-too-large", NS_HTTP_UPLOAD) {
            let max_size = el
                .children()
                .find(|c| c.is("max-file-size", NS_HTTP_UPLOAD))
                .and_then(|m| m.text().trim().parse::<u64>().ok())
                .unwrap_or(0);
            return UploadSlotError::FileTooLarge { max_size };
        }
        if el.is("retry", NS_HTTP_UPLOAD) {
            return UploadSlotError::Retry {
                stamp: el.attr("stamp").map(str::to_string),
            };
        }
    }

    // Тот же порядок, что у `util::stanza_error_reason`: сначала станза без
    // языка, потом любой — чужой язык честнее голого имени условия.
    let text = error
        .texts
        .get("")
        .or_else(|| error.texts.values().next())
        .map(|t| t.trim().to_string())
        .unwrap_or_default();

    match crate::xmpp::util::condition_name(&error.defined_condition) {
        "forbidden" | "not-allowed" => UploadSlotError::NotAllowed,
        condition => UploadSlotError::Other {
            condition: condition.to_string(),
            text,
        },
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
            jid,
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
    for jid in conventional_upload_candidates(server) {
        if !seen.contains(&jid.to_bare().to_string()) {
            seen.push(jid.to_bare().to_string());
            ranked.push((2, jid));
        }
    }

    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, jid)| jid).take(MAX_UPLOAD_PROBES).collect()
}

/// Типовые имена upload-компонента домена `server`. XEP-0363 §3 не требует
/// перечислять компонент в `disco#items`: Prosody (`mod_http_file_share`) и
/// Metronome на голый домен отвечают `service-unavailable`, тогда как
/// компонент живёт и отвечает на disco#info по типовому имени. Отказ списка —
/// повод спросить эти имена, а не сдаваться.
pub fn conventional_upload_candidates(server: &str) -> Vec<Jid> {
    [format!("upload.{server}"), format!("file.upload.{server}")]
        .into_iter()
        .filter_map(|name| name.parse::<Jid>().ok())
        .collect()
}

/// Построить XML <x xmlns='jabber:x:oob'> для Out-of-Band Data (XEP-0066 §3.1).
///
/// Ссылку выдаёт upload-компонент, и на нашу сторону она уже прошла XML-парсер:
/// `&`, `<` и кавычки в ней законны (на проводе они были экранированы). В нашей
/// станции они печатались бы текстом элемента — голый `&` ронял разбор (станция
/// не уходила вовсе, и вызывающий код терял OOB молча), а `</url>` дорисовывал
/// произвольные элементы от нашего имени. Экранирование здесь не косметика:
/// это граница «чужие данные → наша станция».
pub fn build_oob_xml(url: &str) -> String {
    format!(
        r#"<x xmlns='{ns}'><url>{url}</url></x>"#,
        ns = NS_OOB,
        url = xml_escape_attr(url),
    )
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
        // XEP-0363 §4 показывает запрос буквально с сырым именем:
        // `filename='très cool.jpg'`. Percent-encoding здесь обязанностью
        // сервера, который строит PUT/GET-URL (§4: «Non ASCII characters MUST
        // be percent-encoded» — про URL, не про атрибут).
        let xml = build_slot_request("très cool.jpg", 23456, "image/jpeg");
        assert!(xml.contains("filename='très cool.jpg'"));
        let elem: Result<minidom::Element, _> = xml.parse();
        assert!(elem.is_ok());
    }

    #[test]
    fn test_сырое_имя_файла_возвращается_из_xml_без_искажений() {
        // Имя уходит как есть, значит XML-атрибут обязан быть экранирован:
        // «&» в имени ломала бы станзу, а percent-encoding возвращал бы
        // серверу другое имя вместо того, что видит человек.
        for name in [
            "très cool.jpg",
            "a&b.png",
            "отчёт <2026>.pdf",
            "quote\"apos'.txt",
        ] {
            let xml = build_slot_request(name, 10, "application/octet-stream");
            let elem: minidom::Element = xml
                .parse()
                .unwrap_or_else(|e| panic!("станза с именем {name:?} не разобранна: {e}"));
            let got = elem
                .attr("filename")
                .unwrap_or_else(|| panic!("атрибута filename нет в {xml}"));
            assert_eq!(got, name, "имя файла исказилось в слот-запросе");
        }
    }

    #[test]
    fn test_обычные_размер_и_mime_уходят_в_станзу_без_изменений() {
        let xml = build_slot_request("файл.bin", 4_294_967_296, "application/octet-stream");
        let elem: minidom::Element = xml.parse().expect("станза разбирается");
        assert_eq!(elem.attr("size"), Some("4294967296"));
        assert_eq!(elem.attr("content-type"), Some("application/octet-stream"));
    }

    #[test]
    fn test_content_type_с_кавычкой_не_дорисовывает_атрибут() {
        // `filename` экранировался, а `content-type` в той же станции — нет,
        // хотя приходит из того же пути: имя файла диктует расширение, а
        // расширение диктует MIME. Кавычка внутри закрывала атрибут и
        // дописывала рядом чужой.
        let mime = "text/plain' spoofed='x";
        let xml = build_slot_request("отчёт.png", 10, mime);
        let elem: minidom::Element = xml.parse().expect("станза разбирается");
        assert_eq!(elem.attr("content-type"), Some(mime), "тип обрезан кавычкой:\n{xml}");
    }

    #[test]
    fn test_сырой_url_сервера_нормализует_парсер_а_не_мы() {
        // Сняв percent-encoding с имени, мы полагаемся на то, что ленивый
        // сервис, вставивший имя в URL сырым, не ломает запрос: PUT идёт через
        // `Url`, который кодирует путь сам. Это ровно тот парсер, что стоит за
        // `client.put(&slot.put_url)`.
        let url = reqwest::Url::parse("https://h/upload/tok/моё имя.png").expect("URL разбирается");
        let path = url.path();
        assert!(path.starts_with("/upload/tok/"), "путь поехал: {path}");
        assert!(path.ends_with(".png"), "расширение потеряно: {path}");
        assert!(!path.contains(' '), "пробел не закодирован: {path}");
        assert!(
            !!path.is_ascii(),
            "не-ASCII в пути не закодирован: {path}"
        );
    }

    #[test]
    fn test_http_upload_доверяет_тем_же_корням_что_и_xmpp_соединение() {
        // Доверие собирает не код, а набор фич reqwest: с одним только
        // `rustls-tls` клиент знает веб-пакет Mozilla и не знает ни одного
        // системного корня. Итог: аплоад на собственный сервер с собственным CA
        // падает, хотя XMPP-соединение к этому же серверу поднимается — его
        // `tokio-xmpp` строит хранилище на системных корнях.
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("манифест читается");
        let line = manifest
            .lines()
            .find(|l| l.trim_start().starts_with("reqwest "))
            .expect("reqwest объявлен в манифесте");
        assert!(
            line.contains("rustls-tls-native-roots"),
            "reqwest собран без системных корней, аплоад не увидит CA системы: {line}"
        );
    }

    // --- Адрес слота (F5): PUT уезжает только туда, куда мы согласны отдать файл ---

    #[test]
    fn test_https_слот_принимается() {
        let long = "https://upload.example.org/put/7d9f/\
                    %D1%81%D0%BD%D0%B8%D0%BC%D0%BE%D0%BA.png";
        let got = slot_target(long);
        assert!(
            got.is_ok(),
            "https-слот законного компонента отвергнут: {got:?}"
        );
    }

    #[test]
    fn test_http_на_loopback_принимается() {
        // Стенд и локальный компонент: ejabberd стенда отдаёт слот на
        // 127.0.0.1:5380, и требовать от него сертификат — значит не иметь
        // стенда вовсе.
        for addr in ["http://127.0.0.1:5380/upload", "http://[::1]:5380/upload"] {
            assert!(slot_target(addr).is_ok(), "loopback-слот отвергнут: {addr}");
        }
    }

    #[test]
    fn test_имя_под_localhost_считается_локальным() {
        // Prosody стенда выдаёт слот как `http://upload.localhost:5280/…`;
        // имя из `.localhost` не уходит с машины (RFC 6761), маршрут у него
        // нулевой.
        assert!(
            slot_target("http://upload.localhost:5280/x").is_ok(),
            "слот на .localhost отвергнут — Prosody стенда перестанет загружать"
        );
    }

    #[test]
    fn test_обычный_http_вне_loopback_отвергается() {
        // Не шифруется ≠ безопасно: файл уходит открытым текстом через весь
        // маршрут, и достаточно компонента, который экономит на сертификате.
        assert_eq!(
            slot_target("http://files.example.org/put/a.png"),
            Err(SlotReject::PlainHttp("files.example.org".into())),
            "открытый http чужому хосту нельзя"
        );
    }

    #[test]
    fn test_слот_на_адресе_метаданных_отвергается() {
        // 169.254.169.254 — не «ещё один хост», а локальный агент облака, который
        // на PUT с телом ответит токеном роли. Шифрование тут не при чём —
        // потому отказ и под https.
        assert_eq!(
            slot_target("https://169.254.169.254/latest/meta-data/iam/security-credentials/"),
            Err(SlotReject::ReservedAddress("169.254.169.254".into())),
            "адрес метаданных облака не может быть адресом слота"
        );
    }

    #[test]
    fn test_ipv6_link_local_отвергается() {
        // Адрес называется так, как пришёл в слоте — со скобками: это цитата из
        // ответа сервера, а не наша нормализация.
        assert_eq!(
            slot_target("https://[fe80::1]/put"),
            Err(SlotReject::ReservedAddress("[fe80::1]".into())),
            "линк-локальный адрес — соседи по каналу, не файл-сервер"
        );
    }

    #[test]
    fn test_незаданный_адрес_отвергается() {
        assert_eq!(
            slot_target("https://0.0.0.0/put"),
            Err(SlotReject::ReservedAddress("0.0.0.0".into())),
            "0.0.0.0/8 — «эта сеть», туда не отправляют файлы"
        );
    }

    #[test]
    fn test_чужая_схема_отвергается() {
        for addr in [
            "file:///etc/passwd",
            "ftp://files.example.org/a.png",
            "gopher://127.0.0.1:110/",
        ] {
            assert!(
                matches!(slot_target(addr), Err(SlotReject::UnsupportedScheme(_))),
                "PUT по чужой схеме недопустим: {addr}"
            );
        }
    }

    #[test]
    fn test_адрес_без_хоста_отвергается() {
        // Хуже пустого хоста — его подмена. `Url::parse("https:///put/a.png")` не
        // отказывает, а разворачивает адрес в «https://put/a.png»: хостом
        // становится первый сегмент пути (замер Red-прогона), и PUT поехал бы в
        // произвольный домен, которого в станции не было.
        assert_eq!(
            slot_target("https:///put/a.png").err(),
            Some(SlotReject::EmptyHost),
            "адрес без хоста не должен проходить ни на одном уровне"
        );
    }

    #[test]
    fn test_не_адрес_отвергается_а_не_паникует() {
        assert_eq!(
            slot_target("это не адрес").err(),
            Some(SlotReject::Unparsable),
            "неразбираемый адрес обязан отказывать, а не падать"
        );
    }

    // --- Заголовки PUT (XEP-0363 §4, §8) ---

    #[test]
    fn test_в_put_уходят_только_разрешённые_заголовки() {
        // §4: «Other header names MUST be ignored by the requesting entity and
        // MUST NOT be included in the HTTP request». Разрешены ровно три,
        // регистр имени не важен.
        let got = put_headers(&[
            ("Content-Type".into(), "image/png".into()),
            ("Authorization".into(), "Basic abc".into()),
            ("expires".into(), "Wed, 21 Oct 2026 07:28:00 GMT".into()),
            ("X-Custom".into(), "leak".into()),
            ("".into(), "пустое имя".into()),
            ("Cookie".into(), "sid=1".into()),
        ]);
        assert_eq!(
            got,
            vec![
                ("Authorization".into(), "Basic abc".into()),
                ("expires".into(), "Wed, 21 Oct 2026 07:28:00 GMT".into()),
                ("Cookie".into(), "sid=1".into()),
            ],
            "в PUT уехали чужие заголовки либо потерялся разрешённый"
        );
    }

    #[test]
    fn test_переводы_строк_из_заголовков_вырезаются_а_порядок_дублей_остаётся() {
        // §8: «Requesting entities MUST strip any newline characters from the
        // HTTP header names and values». §4: порядок нескольких значений одного
        // имени обязан сохраниться.
        let got = put_headers(&[
            ("Cookie".into(), "a=1\r\nInjected: yes".into()),
            ("Cook\nie".into(), "b=2".into()),
            ("Cookie".into(), "c=3".into()),
        ]);
        assert_eq!(
            got,
            vec![
                ("Cookie".into(), "a=1Injected: yes".into()),
                ("Cookie".into(), "b=2".into()),
                ("Cookie".into(), "c=3".into()),
            ],
            "переводы строк не вырезаны или перепутан порядок значений"
        );
    }

    // --- Текст ошибки загрузки ---

    #[test]
    fn test_текст_ошибки_put_доезжает_до_настоящей_причины() {
        // Display у reqwest::Error односложен («error sending request for
        // url …»): без source() пользователь видит именно то, что и в тикете,
        // — «HTTP PUT failed: error sending request», где нет ни отвергнутого
        // сертификата, ни DNS, ни отказа в соединении.
        let cause = Chain("rustls: invalid peer certificate [UntrustedCert]".into(), None);
        let top = Chain(
            "error sending request for url (https://upload.example.org:5280/upload/ab/cd.png)".into(),
            Some(Box::new(cause)),
        );
        let text = http_error_text(
            "https://upload.example.org:5280/upload/ab/cd.png",
            &top,
        );
        assert!(
            text.contains("UntrustedCert"),
            "причина осталась в source(): {text}"
        );
        assert!(text.contains(":5280/upload/ab/cd.png"), "URL потерян: {text}");
        // reqwest пересказывает адрес внутри своего сообщения; во всей строке
        // он обязан остаться ровно один раз, иначе на адресе слота об него
        // разбивается лимит длины.
        assert_eq!(
            text.matches("upload.example.org").count(),
            1,
            "URL продублирован, лимит съеден адресом: {text}"
        );
    }

    #[test]
    fn test_текст_ошибки_put_без_причины_остаётся_читаемым() {
        let top = Chain("error sending request".into(), None);
        let text = http_error_text("https://h/x", &top);
        assert_eq!(text, "PUT https://h/x: error sending request");
    }

    #[test]
    fn test_длинная_цепочка_не_съедает_корневую_причину() {
        // Обрезать голову, а не хвост: корневая причина — последний элемент.
        // Прежнее усечение оставляло в статусе «error sending request for url
        // (https://…/» — то есть ровно то, с чем пользователь и пришёл.
        let root = Chain("invalid peer certificate: UnknownIssuer".into(), None);
        let middle = Chain("y".repeat(5_000), Some(Box::new(root)));
        let top = Chain("error sending request".into(), Some(Box::new(middle)));
        let text = http_error_text("https://h/x", &top);
        assert!(
            text.contains("UnknownIssuer"),
            "обрезка съела корневую причину: {text}"
        );
        assert!(
            text.chars().count() <= "https://h/x".chars().count() + 220,
            "строка не обрезана: {} символов",
            text.chars().count()
        );
        assert!(
            text.starts_with("PUT https://h/x: …"),
            "усечение головы не помечено: {text}"
        );
    }

    /// Узел цепочки ошибок — тем же механизмом `source()` пользуется reqwest.
    #[derive(Debug)]
    struct Chain(String, Option<Box<dyn std::error::Error + Send + Sync>>);

    impl std::fmt::Display for Chain {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for Chain {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_ref().map(|e| &**e as &(dyn std::error::Error + 'static))
        }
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

    // --- Ошибка слота из пришедшей станции ---

    /// Разбирает отказ так, как его видит транспорт: станцией `Iq`, а не
    /// отдельным элементом. Именно так он приходит с провода.
    fn iq_error(xml: &str) -> xmpp_parsers::stanza_error::StanzaError {
        let iq: xmpp_parsers::iq::Iq = xml
            .parse::<minidom::Element>()
            .expect("станция корректна")
            .try_into()
            .expect("Iq разбирается");
        match iq {
            xmpp_parsers::iq::Iq::Error { error, payload, .. } => {
                assert!(
                    payload.is_none(),
                    "с провода `payload` обязан быть пуст — иначе тест не про тот путь"
                );
                error
            }
            other => panic!("ожидался Iq::Error, получено {other:?}"),
        }
    }

    #[test]
    fn отказ_из_станции_несёт_file_too_large_с_лимитом() {
        let error = iq_error(
            r#"<iq type='error' id='upload-1' xmlns='jabber:client'>
  <error type='modify'>
    <not-acceptable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
    <file-too-large xmlns='urn:xmpp:http:upload:0'>
      <max-file-size>5242880</max-file-size>
    </file-too-large>
  </error>
</iq>"#,
        );
        match slot_error_from_stanza(&error) {
            UploadSlotError::FileTooLarge { max_size } => {
                assert_eq!(max_size, 5242880, "лимит обязан дойти до пользователя")
            }
            other => panic!("ожидался FileTooLarge, получено {other:?}"),
        }
    }

    #[test]
    fn отказ_из_станции_несёт_retry_со_временем() {
        let error = iq_error(
            r#"<iq type='error' id='upload-2' xmlns='jabber:client'>
  <error type='wait'>
    <resource-constraint xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
    <retry xmlns='urn:xmpp:http:upload:0' stamp='2026-12-22T12:00:00Z'/>
  </error>
</iq>"#,
        );
        match slot_error_from_stanza(&error) {
            UploadSlotError::Retry { stamp } => {
                assert_eq!(stamp.as_deref(), Some("2026-12-22T12:00:00Z"))
            }
            other => panic!("ожидался Retry, получено {other:?}"),
        }
    }

    #[test]
    fn отказ_из_станции_без_нагрузки_называет_условие() {
        let error = iq_error(
            r#"<iq type='error' id='upload-3' xmlns='jabber:client'>
  <error type='cancel'>
    <service-unavailable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
  </error>
</iq>"#,
        );
        let reason = slot_error_from_stanza(&error).to_string();
        assert_eq!(reason, "service-unavailable", "условие — единственное, что сказал сервер");
    }

    #[test]
    fn отказ_из_станции_не_теряет_человеческий_текст() {
        let error = iq_error(
            r#"<iq type='error' id='upload-4' xmlns='jabber:client'>
  <error type='cancel'>
    <gone xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
    <text xml:lang='en' xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'>slot expired</text>
  </error>
</iq>"#,
        );
        match slot_error_from_stanza(&error) {
            UploadSlotError::Other { condition, text } => {
                assert_eq!(condition, "gone");
                assert_eq!(text, "slot expired", "сервер объяснил причину — её и показываем");
            }
            other => panic!("ожидался Other, получено {other:?}"),
        }
    }

    #[test]
    fn отказ_из_станции_узнаёт_запрет() {
        let error = iq_error(
            r#"<iq type='error' id='upload-5' xmlns='jabber:client'>
  <error type='auth'>
    <forbidden xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
  </error>
</iq>"#,
        );
        assert!(matches!(
            slot_error_from_stanza(&error),
            UploadSlotError::NotAllowed
        ));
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

    #[test]
    fn test_ссылка_с_амперсандом_доезжает_в_oob_без_потерь() {
        // URL строит upload-компонент, и `?token=…&exp=…` в нём законен. Без
        // экранирования станза не разбирается, а вызывающий код теряет OOB
        // -элемент молча: в чат уходит сообщение без ссылки.
        let url = "https://upload.example.org/f/abc?token=1&exp=2";
        let xml = build_oob_xml(url);
        let elem: minidom::Element = xml
            .parse()
            .unwrap_or_else(|e| panic!("станза со ссылкой не разобрана ({e}):\n{xml}"));
        assert_eq!(
            elem.children()
                .find(|c| c.is("url", NS_OOB))
                .map(|c| c.text()),
            Some(url.to_string()),
            "ссылка исказилась в OOB"
        );
    }

    #[test]
    fn test_ссылка_не_закрывает_url_и_не_дорисовывает_элемент() {
        // Текст из чужого ответа печатается в нашей исходящей станции — ровно
        // класс CVE-2026-113867. Голый `</url>` превращает ответ компонента в
        // произвольный XML, отправленный от нашего имени.
        let xml = build_oob_xml("https://e/f</url><spoofed/>");
        let elem: minidom::Element = xml
            .parse()
            .unwrap_or_else(|e| panic!("станза не разобрана ({e}):\n{xml}"));
        assert_eq!(elem.children().count(), 1, "в <x> вырос чужой элемент:\n{xml}");
    }

    #[test]
    fn test_любая_ссылка_из_ответа_компонента_не_ломает_станзу() {
        // `get_url` пришёл из XML-атрибута, то есть это уже расшифрованный
        // текст: `&`, `<`, `"` и кавычки в нём законны (на проводе они были бы
        // экранированы), а управляющих символов нет вовсе — XML 1.0 их не
        // пропускает. Значит разбор исходящей станции обязан удаваться для
        // любого такого адреса, и предупреждение в вызывающем коде остаётся
        // подстраховкой, а не штатной веткой.
        for url in [
            "https://u/f?a=1&b=2",
            "https://u/f?t=<script>&x=\"y'z\"",
            "https://u/файл #1.png",
            "https://u/f?tok=%D1%82&",
            "https://u/f/x</url></x><y/>",
        ] {
            let xml = build_oob_xml(url);
            let elem: minidom::Element = xml
                .parse()
                .unwrap_or_else(|e| panic!("станза со ссылкой {url:?} не разобрана ({e}):\n{xml}"));
            let urls: Vec<String> = elem
                .children()
                .filter(|c| c.is("url", NS_OOB))
                .map(|c| c.text())
                .collect();
            assert_eq!(urls, vec![url.to_string()], "ссылка {url:?} исказилась");
        }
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

    /// Ш29 — из чего складываются 270-330 мкс нашего процессорного времени на
    /// блок (столько дала клетка `p29-ibb-cpu.txt` на release-бинаре: utime+stime
    /// за окно 1024 блоков, 280-340 мС по прогонам). Клетка мерит окно целиком и
    /// не отличает base64 от разбора XML; здесь каждый шаг пути посчитан
    /// отдельно, на тех же 4 KiB чанках, что гоняет стенд.
    ///
    /// Запуск (замер, а не проверка — в обычный прогон не лезет):
    ///   CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command \
    ///     cargo test --release bench_ibb_block_cost -- --ignored --nocapture
    #[test]
    #[ignore = "замер времени, не утверждение"]
    fn bench_ibb_block_cost() {
        use std::hint::black_box;
        use std::time::Instant;

        const BLOCK: usize = 4096;
        const BLOCKS: u16 = 1024;
        let data: Vec<u8> = (0..BLOCK).map(|i| (i % 251) as u8).collect();
        let per = |d: std::time::Duration| d.as_micros() as f64 / BLOCKS as f64;

        let t = Instant::now();
        for seq in 0..BLOCKS {
            black_box(build_ibb_data_xml("ibb-5", seq, black_box(&data)));
        }
        let форматирование = t.elapsed();

        // Строка, полученная выше, — ровно то, что на каждом блоке отдаётся
        // `str::parse`: полный цикл токенизации только что собранного XML.
        let wire = build_ibb_data_xml("ibb-5", 0, &data);
        let t = Instant::now();
        for _ in 0..BLOCKS {
            let el: minidom::Element = black_box(&wire).parse().unwrap();
            black_box(el);
        }
        let разбор = t.elapsed();

        // Тот же блок без `String` и без обратного разбора: билдер minidom
        // (именно так собран `<received/>` в xep_0184.rs).
        use base64::Engine;
        let t = Instant::now();
        for seq in 0..BLOCKS {
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(black_box(&data));
            let el = minidom::Element::builder("data", NS_IBB)
                .attr(minidom::rxml::xml_ncname!("seq").to_owned(), seq)
                .attr(
                    minidom::rxml::xml_ncname!("sid").to_owned(),
                    "ibb-5".to_string(),
                )
                .append(minidom::Node::Text(encoded))
                .build();
            black_box(el);
        }
        let билдер = t.elapsed();

        // Сериализация готового элемента в байты сокета — её делает не наш код,
        // а tokio-xmpp, но платим мы на каждом блоке.
        let el: minidom::Element = wire.parse().unwrap();
        let t = Instant::now();
        for _ in 0..BLOCKS {
            let mut buf: Vec<u8> = Vec::new();
            black_box(&el).write_to(&mut buf).unwrap();
            black_box(buf);
        }
        let сериализация = t.elapsed();

        eprintln!(
            "блок {BLOCK} Б × {BLOCKS}: base64+format!={:?}  parse={:?}  \
             билдер+base64={:?}  write_to={:?}  (на блок: {:.1} / {:.1} / {:.1} / {:.1} мкс)",
            форматирование,
            разбор,
            билдер,
            сериализация,
            per(форматирование),
            per(разбор),
            per(билдер),
            per(сериализация),
        );
        assert!(
            per(билдер) < per(форматирование) + per(разбор),
            "билдер обязан быть дешевле цикла String→parse"
        );
    }
}
