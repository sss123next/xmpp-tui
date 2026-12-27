//! Утилиты XMPP: чистые функции для работы с JID, временем, станзами.
//!
//! Все функции в этом модуле — чистые (без side-эффектов, без I/O).

use std::collections::HashSet;
use std::str::FromStr;
use xmpp_parsers::jid::{BareJid, Jid};
use xmpp_parsers::message::Message;

/// Нормализовать JID до голой части (без ресурса).
///
/// Живые станзы приходят с ресурсом (`alice@example.org/телефон`), архивная и
/// carbon-копии — без него или с другим. Ключу по полному JID одна переписка
/// расползается на несколько строк истории, и `/recent` показывает её кусками.
pub fn bare_key(jid: &str) -> String {
    Jid::from_str(jid)
        .map(|j| j.to_bare().to_string())
        .unwrap_or_else(|_| jid.to_string())
}

/// Наш ли это JID? Сравниваем голые части.
pub fn is_own(from: &Jid, local_jid: &str) -> bool {
    from.to_bare().to_string() == bare_key(local_jid)
}

/// Куда ложится архивная станция XEP-0313 и чья она — `(peer, mine, groupchat)`.
///
/// Три дороги у одной строки: комната — для группового чата (`from` там
/// `комната/ник`), получатель — для моей станции (автор в архиве — мой же JID),
/// автор — для чужой.
///
/// `type='groupchat'`, приехавший от моего же JID, — не комнатная реплика, а моя
/// собственная станция, сохранённая в ЛИЧНОМ архиве: он отвечает и на
/// `with=<комната>` (в s2s-комнате с молчаливым `mod_mam_muc` история нередко
/// лежит только там), и в такой записи комната — получатель, а не отправитель.
/// Без этого разворота моя реплика легла бы в буфер «разговора с самим собой».
pub fn archived_peer(
    from: &Jid,
    to: Option<&Jid>,
    type_: &xmpp_parsers::message::MessageType,
    local_jid: &str,
) -> (String, bool, bool) {
    let mine = is_own(from, local_jid);
    let groupchat =
        type_ == &xmpp_parsers::message::MessageType::Groupchat && !mine;
    let peer = if groupchat {
        from.to_bare().to_string()
    } else if mine {
        to.map(|j| j.to_string()).unwrap_or_else(|| from.to_string())
    } else {
        from.to_string()
    };
    (peer, mine, groupchat)
}

/// Оригинальная дата станции из `<delay xmlns='urn:xmpp:delay'>` (XEP-0203).
///
/// Три дороги несут сообщение позже, чем оно было отправлено: MAM-выкладка,
/// carbon-копия и отложенная доставка. Без `stamp` все они записывались с
/// «сейчас», и история показывала вчерашний разговор сегодняшним числом.
pub fn extract_delay(msg: &Message) -> Option<i64> {
    for payload in &msg.payloads {
        if payload.is("delay", "urn:xmpp:delay") {
            let stamp_attr = payload.attr("stamp")?;
            return parse_xep0082_stamp(stamp_attr);
        }
    }
    None
}

/// Парсинг XEP-0082 DateTime (§3.2) в Unix timestamp.
///
/// Пояс обязателен и допускается в обеих формах стандарта — «Z» и числовом
/// смещении (`+03:00`), — как и дробные секунды любой длины. Прежний самодельный
/// разбор признавал только «Z» и отвечал `None` на
/// `2020-01-01T03:00:00+03:00` — законную дату `<delay/>` от транспорта с
/// локальным поясом; станция без даты садилась в ленту и в архив как «сейчас».
/// Разбирается RFC 3339 — тот же профиль, которым `mam_start` пишет границу
/// докачки.
pub fn parse_xep0082_stamp(s: &str) -> Option<i64> {
    // XEP-0082: CCYY-MM-DDThh:mm:ss[.sss][TZD]
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::parse(s, &Rfc3339)
        .ok()
        .map(|dt| dt.unix_timestamp())
}

/// Текущее время в Unix timestamp.
pub fn now_unix() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Разобрать JID комнаты на (bare_room, nick). Если ресурса нет — nick = "?".
pub fn split_muc_from(from: &Jid) -> (String, String) {
    let room = from.to_bare().to_string();
    let nick = from
        .resource()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "?".into());
    (room, nick)
}

/// Относится ли presence к присутствию участника комнаты (XEP-0045)?
///
/// Признак — ресурс (ник оккупанта) И нагрузка `muc#user` либо членство в
/// комнате-отправителе. Само по себе наличие ресурса признаком не было и не
/// является: `<presence from='иван@example.org/телефон'/>` — это девайс обычного
/// контакта, а раньше такой стенз записывался в комнату `иван@example.org` с
/// участником `телефон`. Presence от голого JID комнаты (смена темы, анонс)
/// участником тоже не является.
pub fn presence_is_muc(from: &Jid, has_muc_payload: bool, joined_rooms: &HashSet<BareJid>) -> bool {
    from.resource().is_some() && (has_muc_payload || joined_rooms.contains(&from.to_bare()))
}

/// JID по умолчанию (для сообщений без from).
pub fn default_jid() -> Jid {
    Jid::from(BareJid::from_str("unknown@invalid").expect("static JID is valid"))
}

/// Смещение пояса для отображения: системное, UTC как запасной вариант.
///
/// Считается один раз на процесс: `now_local()` не обязан срабатывать при
/// каждом вызове в многопоточном процессе, а лента чата не должна менять пояс
/// на ходу — иначе строки одного экрана начнут расходиться во времени.
/// Хранение и wire-формат (XEP-0082 / RFC 3339) пояса не касаются: они
/// остаются в UTC.
pub fn display_offset() -> time::UtcOffset {
    static OFFSET: std::sync::OnceLock<time::UtcOffset> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| match time::OffsetDateTime::now_local() {
        Ok(dt) => dt.offset(),
        Err(e) => {
            // Молчаливый UTC — это жалоба «время в чате по GMT»: пусть
            // первопричина (нет TZ и нет /etc/localtime) видна в логе.
            tracing::warn!(
                "now_local: {e} — пояс не определён, лента уйдёт в UTC; \
                 выставьте TZ или /etc/localtime"
            );
            time::UtcOffset::UTC
        }
    })
}

/// Форматировать timestamp в HH:MM для отображения.
pub fn format_ts(timestamp: i64) -> String {
    if let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(timestamp) {
        let local = dt.to_offset(display_offset());
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else {
        "--:--".into()
    }
}

/// Форматировать timestamp в RFC 3339 для MAM-запроса — функция, обратная
/// [`parse_xep0082_stamp`].
pub fn format_rfc3339(ts: i64) -> Option<String> {
    let dt = time::OffsetDateTime::from_unix_timestamp(ts).ok()?;
    dt.format(&time::format_description::well_known::Rfc3339)
            .ok()
}

/// Имя условия ошибки — то же, что имя элемента в пространстве имён станз
/// (RFC 6120 §8.3.3).
///
/// `xmpp-parsers` держит провода в атрибутах `#[xml(name = ...)]` и строку не
/// отдаёт, поэтому список здесь — единственное место, где условие становится
/// текстом для пользователя. Match намеренно без `_`: пусть сборка упадёт, когда
/// апстрим добавит условие, чем молча соврёт «unknown error» там, где сервер
/// объяснил причину.
pub(crate) fn condition_name(
    condition: &xmpp_parsers::stanza_error::DefinedCondition,
) -> &'static str {
    use xmpp_parsers::stanza_error::DefinedCondition as C;
    match condition {
        C::BadRequest => "bad-request",
        C::Conflict => "conflict",
        C::FeatureNotImplemented => "feature-not-implemented",
        C::Forbidden => "forbidden",
        // `gone` и `redirect` несут `<item address='…'>` — куда идти, нам не
        // важно: пользователю нужно имя причины, а адрес описывает `<text/>`.
        C::Gone { .. } => "gone",
        C::InternalServerError => "internal-server-error",
        C::ItemNotFound => "item-not-found",
        C::JidMalformed => "jid-malformed",
        C::NotAcceptable => "not-acceptable",
        C::NotAllowed => "not-allowed",
        C::NotAuthorized => "not-authorized",
        C::PolicyViolation => "policy-violation",
        C::RecipientUnavailable => "recipient-unavailable",
        C::Redirect { .. } => "redirect",
        C::RegistrationRequired => "registration-required",
        C::RemoteServerNotFound => "remote-server-not-found",
        C::RemoteServerTimeout => "remote-server-timeout",
        C::ResourceConstraint => "resource-constraint",
        C::ServiceUnavailable => "service-unavailable",
        C::SubscriptionRequired => "subscription-required",
        C::UndefinedCondition => "undefined-condition",
        C::UnexpectedRequest => "unexpected-request",
    }
}

/// Имя `@type` presence-станции на языке протокола — для журнала.
///
/// Живёт рядом с [`condition_name`] по той же причине: `xmpp-parsers` держит
/// провода в атрибутах `#[xml(name = ...)]` и строку не отдаёт, а журнал обязан
/// печатать то, что ушло на сокет, — `Debug` выдаёт `Subscribed` там, где на
/// проводе `subscribed`.
pub fn presence_type_name(
    t: &xmpp_parsers::presence::Type,
) -> &'static str {
    use xmpp_parsers::presence::Type;
    match t {
        Type::None => "available",
        Type::Error => "error",
        Type::Probe => "probe",
        Type::Subscribe => "subscribe",
        Type::Subscribed => "subscribed",
        Type::Unavailable => "unavailable",
        Type::Unsubscribe => "unsubscribe",
        Type::Unsubscribed => "unsubscribed",
    }
}

/// Текст ошибки по разобранному `<error/>`.
///
/// Человекочитаемое сообщение ищется сначала под пустым ключом (это станза без
/// `xml:lang`, каноничная форма), затем на любом языке: показать пользователю
/// чужой язык честнее, чем голое `service-unavailable`.
///
/// Для станций, где `<error/>` доходит неразобранным (`payloads` у presence и
/// message), есть свой читатель — `app::presence_error_text` /
/// `app::message_error_text`: `StanzaError` падает на станции с незнакомым
/// условием, а терять из-за этого событие нельзя.
pub fn stanza_error_reason(error: &xmpp_parsers::stanza_error::StanzaError) -> String {
    if let Some(note) = error.texts.get("").or_else(|| error.texts.values().next()) {
        let note = note.trim();
        if !note.is_empty() {
            return note.to_string();
        }
    }
    condition_name(&error.defined_condition).to_string()
}

/// Извлечь текст ошибки из IQ error (для disco-ошибок, подаётся как `String`).
///
/// `Iq::Error.payload` — это приложенный сервером исходный XML запроса
/// (RFC 6120 §8.3.1: «MAY include», «recipients MUST NOT rely on this»), а не
/// само `<error/>`; `xmpp-parsers` заполняет только `payload` конструктором и
/// оставляет его `None` при разборе с провода. Прежняя ветка
/// `payload: Some(el)` поэтому не срабатывала никогда, и любая ошибка — отказ
/// архива, недоступный disco — превращалась в «unknown error».
pub fn extract_iq_error_text(iq: &xmpp_parsers::iq::Iq) -> String {
    if let xmpp_parsers::iq::Iq::Error { error, .. } = iq {
        return stanza_error_reason(error);
    }
    "unknown error".to_string()
}

/// Машинка живости соединения по XEP-0199: считает пинги, оставшиеся без ответа.
///
/// Отправить пинг — ещё не значит проверить соединение. Запись в сокет, который
/// противная сторона только ACK'ит (замороженный прокси, зависший сервер,
/// съехавший NAT), проходит успешно, и молчаливый клиент держит «онлайн» до
/// TCP-таймаута: ровно так П.12 и держал 2,5 минуты. Ответ `<iq type='result'/>`
/// — единственное доказательство, что потоком пользуются в обе стороны, поэтому
/// здесь учитывается именно он, а его отсутствие через `response_timeout_ms`
/// копится в `unanswered` и после `max_unanswered` объявляет соединение мёртвым.
///
/// Часы приходят параметром — внутри модуля часы не тикают, и машина
/// проигрывается в тесте на любых числах.
#[derive(Debug)]
pub struct PingWatch {
    /// Сколько ждём ответ на отправленный пинг, мс.
    response_timeout_ms: u64,
    /// После скольких непокрытых пингов соединение считается мёртвым.
    max_unanswered: u32,
    /// id пинга без ответа и мс, когда он отправлен.
    outstanding: Option<(String, u64)>,
    unanswered: u32,
    dead: bool,
}

/// Что делать по итогам тика таймера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingAction {
    /// Послать пинг — первый или очередной.
    Send,
    /// Рановато: ответ на последний пинг ещё не опоздал.
    Wait,
    /// `unanswered` пингов подряд без ответа; `silent_for_ms` — сколько не
    /// дождались ответа на последний.
    Dead { unanswered: u32, silent_for_ms: u64 },
}

impl PingWatch {
    pub fn new(response_timeout_ms: u64, max_unanswered: u32) -> Self {
        Self {
            response_timeout_ms,
            max_unanswered,
            outstanding: None,
            unanswered: 0,
            dead: false,
        }
    }

    /// Тик таймера: решить, пинговать ли, ждать ли ещё или рвать соединение.
    pub fn on_tick(&mut self, now_ms: u64) -> PingAction {
        if self.dead {
            // Мёртвое не оживает: решение не должно зависеть от того, сколько
            // тиков успело догнать до `break`.
            return PingAction::Dead { unanswered: self.unanswered, silent_for_ms: 0 };
        }
        if let Some((_, sent_ms)) = self.outstanding {
            let silent_for = now_ms.saturating_sub(sent_ms);
            if silent_for < self.response_timeout_ms {
                // Тики догоняют друг друга (`MissedTickBehavior::Burst`), когда
                // цикл был занят гигантской пачкой MAM: сгоревший тик не имеет
                // права съесть бюджет ответа.
                return PingAction::Wait;
            }
            self.outstanding = None;
            self.unanswered += 1;
            if self.unanswered >= self.max_unanswered {
                self.dead = true;
                return PingAction::Dead { unanswered: self.unanswered, silent_for_ms: silent_for };
            }
        }
        PingAction::Send
    }

    /// Пинг с этим id ушёл в поток.
    pub fn on_sent(&mut self, id: String, now_ms: u64) {
        self.outstanding = Some((id, now_ms));
    }

    /// Приехал `<iq>` с нашим id — ответ или отказ (RFC 6120 §8.3.1: отказ
    /// приходит с тем же id и живого сервера доказывает ровно так же хорошо).
    /// true — это был именно непокрытый пинг, серии сброшены.
    pub fn on_response(&mut self, id: &str) -> bool {
        match &self.outstanding {
            Some((pending, _)) if pending == id => {
                self.outstanding = None;
                self.unanswered = 0;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bare_key_strips_resource() {
        assert_eq!(bare_key("alice@example.org/phone"), "alice@example.org");
        assert_eq!(bare_key("alice@example.org"), "alice@example.org");
        assert_eq!(
            bare_key("room@conference.test/nick"),
            "room@conference.test"
        );
        // Invalid JID passes through
        assert_eq!(bare_key("not a jid"), "not a jid");
    }

    #[test]
    fn test_now_unix_is_positive() {
        let now = now_unix();
        assert!(now > 1_700_000_000, "now_unix must be current: {now}");
    }

    /// Метки ленты живут в локальном поясе, а не в GMT: `display_offset`
    /// обязан совпадать с системным смещением. Если `now_local()` молча
    /// провалится (нет TZ и нет /etc/localtime), чат уедет в UTC — именно
    /// это ловит тест на машине не в UTC. Оракул — libc-`date`,
    /// независимый от `time`.
    #[test]
    fn t_пояс_совпадает_с_системным() {
        let out = std::process::Command::new("date")
            .arg("+%z")
            .output()
            .expect("`date` доступен");
        let raw = String::from_utf8(out.stdout).unwrap().trim().to_string();
        // Формат "%z": ±HHMM (иногда ±HH:MM — нормализуем).
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        let sign = if raw.starts_with('-') { -1 } else { 1 };
        let hours: i32 = digits[..2].parse().unwrap();
        let mins: i32 = digits[2..4].parse().unwrap();
        let want = time::UtcOffset::from_whole_seconds(sign * (hours * 3600 + mins * 60))
            .expect("смещение из `date` в допуске");
        assert_eq!(
            display_offset(),
            want,
            "пояс ленты должен быть системным ({want}), а не UTC-фолбэком"
        );
    }

    /// Явный `TZ` обязателен к уважению даже если система в другом поясе:
    /// `TZ=Asia/Tokyo cargo test` обязан увидеть +09:00. Вне такого прогона
    /// тест молча пропускается — проверять чужой пояс без разрешения нельзя.
    #[test]
    fn t_пояс_берётся_из_tz() {
        if std::env::var("TZ").as_deref() != Ok("Asia/Tokyo") {
            return;
        }
        assert_eq!(
            display_offset(),
            time::UtcOffset::from_hms(9, 0, 0).unwrap(),
            "TZ=Asia/Tokyo обязан давать +09:00"
        );
        // Эпоха в Токио — девять утра; формат HH:MM.
        assert_eq!(format_ts(0), "09:00");
    }

    #[test]
    fn test_parse_xep0082_stamp_valid() {
        let ts = parse_xep0082_stamp("2026-12-14T15:30:00Z").unwrap();
        assert!(ts > 0);
    }

    #[test]
    fn test_parse_xep0082_stamp_invalid() {
        assert!(parse_xep0082_stamp("not-a-date").is_none());
        assert!(parse_xep0082_stamp("").is_none());
    }

    fn jid(s: &str) -> Jid {
        Jid::from_str(s).unwrap()
    }

    const GC: &xmpp_parsers::message::MessageType =
        &xmpp_parsers::message::MessageType::Groupchat;
    const CHAT: &xmpp_parsers::message::MessageType =
        &xmpp_parsers::message::MessageType::Chat;

    /// Комнатная реплика принадлежит комнате — притом голой её части: буферы
    /// ключуются по bare-JID, а `from` в архиве всегда с ником.
    #[test]
    fn t_архивная_групповая_станция_принадлежит_комнате() {
        let (peer, mine, groupchat) = archived_peer(
            &jid("room@conf.example/nick"),
            Some(&jid("me@example.org/Console")),
            GC,
            "me@example.org",
        );
        assert_eq!(peer, "room@conf.example");
        assert!(!mine, "реплику ника нельзя выдавать за свою");
        assert!(groupchat);
    }

    /// Коварный случай П.3: личный архив отвечает на `with=<комната>` и моими
    /// же станциями, где `type='groupchat'`, а `from` — мой JID. Без разворота
    /// строка уехала бы в буфер «разговора с собой».
    #[test]
    fn t_своя_групповая_станция_из_личного_архива_идёт_в_комнату() {
        let (peer, mine, groupchat) = archived_peer(
            &jid("me@example.org/Console"),
            Some(&jid("room@conf.example")),
            GC,
            "me@example.org/Console",
        );
        assert_eq!(peer, "room@conf.example", "комната — получатель, не автор");
        assert!(mine, "это моя реплика, она должна быть исходящей");
        assert!(!groupchat, "ник из моего ресурса выдумывать незачем");
    }

    /// В личном архиве автор моей строки — я сам, поэтому собеседник —
    /// получатель.
    #[test]
    fn t_архивная_строка_от_меня_кладётся_к_получателю() {
        let (peer, mine, groupchat) = archived_peer(
            &jid("me@example.org"),
            Some(&jid("alice@example.org")),
            CHAT,
            "me@example.org",
        );
        assert_eq!(peer, "alice@example.org");
        assert!(mine);
        assert!(!groupchat);
    }

    /// Чужая строка остаётся при своём авторе.
    #[test]
    fn t_чужая_архивная_строка_остаётся_при_авторе() {
        let (peer, mine, groupchat) = archived_peer(
            &jid("alice@example.org"),
            Some(&jid("me@example.org")),
            CHAT,
            "me@example.org",
        );
        assert_eq!(peer, "alice@example.org");
        assert!(!mine);
        assert!(!groupchat);
    }

    #[test]
    fn test_format_ts() {
        let ts = 1_700_000_000;
        let formatted = format_ts(ts);
        assert!(!formatted.is_empty());
        assert!(
            formatted.contains(':'),
            "HH:MM format expected, got {formatted}"
        );
    }

    /// Отображаемое время не должно расходиться между молчаливыми копиями
    /// `HH:MM`: лента, контекст поиска и прогресс MAM обязаны показывать одну и
    /// ту же метку одинаково. Wire-формат при этом остаётся в UTC.
    #[test]
    fn test_отображаемое_время_согласовано() {
        let ts = 1_700_000_000;
        let expected = format_ts(ts);

        assert_eq!(crate::app::format_ts_unix(ts), expected, "format_ts_unix");
        assert_eq!(
            crate::app::format_ts_config(ts, false, "time"),
            expected,
            "format_ts_config"
        );

        let iso = format_rfc3339(ts).expect("iso форматируется");
        assert!(iso.ends_with('Z'), "wire-формат обязан остаться в UTC: {iso}");
    }

    // --- Машинка живости по XEP-0199 (П.21) ---
    //
    // Числа такие же, как в проде (интервал 30 с, бюджет ответа 20 с, два
    // непокрытых пинга), только в миллисекундах и на руках: здесь нет ни
    // сокета, ни часов, и проигрывается ровно та ветка, на которой настоящий
    // цикл рвёт соединение.

    const RESPONSE_MS: u64 = 20_000;
    const MAX_UNANSWERED: u32 = 2;

    fn watch() -> PingWatch {
        PingWatch::new(RESPONSE_MS, MAX_UNANSWERED)
    }

    #[test]
    fn test_ping_watch_sends_the_first_ping_at_once() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send, "на старте пинговать надо");
        w.on_sent("ping-1".into(), 0);
    }

    #[test]
    fn test_ping_watch_waits_while_the_reply_is_not_late() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send);
        w.on_sent("ping-1".into(), 0);
        assert_eq!(
            w.on_tick(10_000),
            PingAction::Wait,
            "10 с с запроса — сервер ещё вправе отвечать"
        );
    }

    /// Первый непокрытый тик — ещё не смерть: обязан уйти второй запрос, и
    /// только отсутствие ответа на него решает дело.
    #[test]
    fn test_ping_watch_needs_two_unanswered_pings_to_declare_death() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send);
        w.on_sent("ping-1".into(), 0);

        assert_eq!(w.on_tick(30_000), PingAction::Send, "первый промах — пингуем ещё раз");
        w.on_sent("ping-2".into(), 30_000);

        assert_eq!(
            w.on_tick(60_000),
            PingAction::Dead { unanswered: 2, silent_for_ms: 30_000 },
            "второй промах — соединение мёртво"
        );
    }

    #[test]
    fn test_ping_watch_reply_resets_the_streak() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send);
        w.on_sent("ping-1".into(), 0);
        assert!(w.on_response("ping-1"), "наш id обязан быть узнан");

        // Промах был бы засчитан здесь, если бы ответ не сбросил серию.
        assert_eq!(w.on_tick(30_000), PingAction::Send);
        w.on_sent("ping-2".into(), 30_000);
        assert_eq!(
            w.on_tick(60_000),
            PingAction::Send,
            "серия после ответа обязала начаться заново, а не продолжиться"
        );
    }

    /// Капкан `MissedTickBehavior::Burst`: пока цикл переваривал гигантскую
    /// пачку MAM, тики накапливаются и затем выстреливают подряд. Если считать
    /// промахом каждый тик, живой сервер умрёт за два мгновенных тика.
    #[test]
    fn test_ping_watch_burst_ticks_do_not_burn_the_budget() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send);
        w.on_sent("ping-1".into(), 0);

        for t in [1, 2, 5, 19_999] {
            assert_eq!(w.on_tick(t), PingAction::Wait, "тик в {t} мс не просрочен");
        }
        assert_eq!(w.on_tick(20_000), PingAction::Send, "просрочка считается с мс отправки");
    }

    #[test]
    fn test_ping_watch_ignores_someone_elses_id() {
        let mut w = watch();
        assert_eq!(w.on_tick(0), PingAction::Send);
        w.on_sent("ping-1".into(), 0);

        assert!(!w.on_response("mam-7"), "чужой id не покрывает наш пинг");
        assert!(!w.on_response("ping-2"), "и будущий наш — тоже");
        assert_eq!(w.on_tick(30_000), PingAction::Send, "серия не сбросилась");
    }

    #[test]
    fn test_ping_watch_dead_is_sticky() {
        let mut w = watch();
        w.on_tick(0);
        w.on_sent("ping-1".into(), 0);
        w.on_tick(30_000);
        w.on_sent("ping-2".into(), 30_000);
        assert!(matches!(w.on_tick(60_000), PingAction::Dead { .. }));

        assert!(
            matches!(w.on_tick(60_001), PingAction::Dead { .. }),
            "догнавший тик не обязан переигрывать решение"
        );
        assert!(
            !w.on_response("ping-2"),
            "поздний ответ мёртвому соединению уже ничего не должен"
        );
    }
}
