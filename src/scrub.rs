//! Санитизация входящего текста: сеть не имеет права печатать в терминал.
//!
//! Угроза (F3 из `research/cve-xmpp/code-audit.md`): тело станции, ник
//! участника и `<subject/>` приезжают ровно такими, какими их послал
//! отправитель. Пока кадр рисует `ratatui`, управляющие глифы молча выбрасывает
//! `Buffer::set_symbol` внутри `ratatui-core` — то есть защита живёт в чужом
//! crate и исчезает вместе с ним: собственный цикл записи в буфер, другой
//! backend или просто запись в файл возвращают примитив «любой входящий DM =
//! произвольные escape-последовательности на проводе». Чем это кончается:
//! OSC 52 пишет в буфер обмена, OSC 8 рисует кликабельную ссылку на чужой
//! адрес, OSC 0/2 переписывают заголовок окна, OSC 10/11 ЗАПРАШИВАЮТ цвета —
//! и ответ терминала приходит в наш же stdin, то есть чужие байты притворяются
//! нажатыми клавишами (класс CVE-2018-16873 для терминалов-жертв).
//!
//! Поэтому чистим сами и на входе: дальше по тракту идут те же байты, что
//! человек видит, — и в ленте, и в базе, и в уведомлении.
//!
//! Границы две: [`scrub_event`] на входе в TUI (`App::handle_xmpp_event`) и
//! вызов из `store_message` на входе в базу. Строки из базы уезжают в ленту при
//! загрузке истории (`load_history_at_offset`), минуя первую границу, поэтому
//! «вычистили на приёме» без второй означало бы дыру в два захода.
//!
//! Правила:
//! * C0 (`U+0000..=U+001F`), кроме `'\t'` и `'\n'`, и DEL (`U+007F`) — в
//!   каретную нотацию: `ESC` → `^[`, `BEL` → `^G`, DEL → `^?`. Это два
//!   печатных ASCII-знака: ширина гарантирована, `wrap.rs` и оракул экрана не
//!   сбиваются, и главное — человек ВИДИТ, что в теле был `ESC`, вместо
//!   «сообщение куда-то съехало».
//! * C1 (`U+0080..=U+009F`) → `U+FFFD`: каретной нотации для них нет, а
//!   `U+009B` (CSI) запускает последовательность ровно так же, как `ESC [`.
//! * Двунаправленные ограничители `U+202A..=U+202E` и `U+2066..=U+2069` →
//!   `U+FFFD`: сами они не печатаются, но переставляют порядок знаков так, что
//!   адрес `evil.com` + `U+202E` + `gpj.` читается как `pj.com/evil`
//!   (CVE-2021-42574; литеру с настоящим `U+202E` в этот комментарий не
//!   вставить — сам компилятор её отвергает по
//!   `text_direction_codepoint_in_literal`, что и есть лучшая реклама
//!   правки). `U+200E` и
//!   `U+200F` (LRM/RLM) не трогаем: их законно порождает арабский и иврит, и
//!   корпус `corpus.rs` содержит их в живых текстах.
//! * `'\r'` → `^M`: возврат каретки в середине строки ленты ничего не значит,
//!   а CRLF до нас нормализует XML-парсер (XML §2.11) — отдельная обработка
//!   `\r\n` означала бы прятать то, что как раз стоит показывать.
//!
//! Возврат — [`Cow`]: чистый текст (подавляющее большинство станций) не
//! копируется вообще.

use std::borrow::Cow;

use crate::xmpp::XmppEvent;

/// C0-знаки, переживающие чистку: Tab (выравнивание логов и таблиц) и LF
/// (многоабзацные тела приезжают из архива целиком — см.
/// `test_extract_mam_forwarded_multiline_body`).
fn kept_control(ch: char) -> bool {
    matches!(ch, '\t' | '\n')
}

/// Знак, который не должен доехать до терминала ни при каких обстоятельствах.
fn inbound_unsafe(ch: char) -> bool {
    let cp = ch as u32;
    (cp < 0x20 && !kept_control(ch))
        || cp == 0x7F
        || (0x80..=0x9F).contains(&cp)
        || (0x202A..=0x202E).contains(&cp)
        || (0x2066..=0x2069).contains(&cp)
}

/// Каретная нотация C0/DEL: `^` + знак на `0x40` выше, DEL → `^?`.
fn caret(ch: char) -> Option<&'static str> {
    let cp = ch as u32;
    if cp < 0x20 {
        // Табуляция и перенос сюда не доходят: они переживают чистку.
        Some(CARET_TABLE[cp as usize])
    } else if cp == 0x7F {
        Some("^?")
    } else {
        None
    }
}

/// Таблица каретных нотаций для `U+0000..=U+001F`; ячейки `@A..^_` для Tab и
/// LF в ней стоят, но до них не доходит — см. [`kept_control`].
const CARET_TABLE: [&str; 0x20] = [
    "^@", "^A", "^B", "^C", "^D", "^E", "^F", "^G", "^H", "^I", "^J", "^K", "^L", "^M", "^N",
    "^O", "^P", "^Q", "^R", "^S", "^T", "^U", "^V", "^W", "^X", "^Y", "^Z", "^[", "^\\", "^]",
    "^^", "^_",
];

/// Заменяет опасные знаки в ТЕЛЕ, приехавшем из сети.
pub fn scrub_inbound(text: &str) -> Cow<'_, str> {
    // Поиск до первого опасного знака: чистое тело (подавляющее большинство
    // станций) уходит без аллокации и без прогона по всем символам.
    let Some(first) = text.find(inbound_unsafe) else {
        return Cow::Borrowed(text);
    };
    // Хвост пересобираем целиком: опасный знак уже найден, а каретная нотация
    // длиннее самого знака, так что «подправить на месте» всё равно не выйдет.
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(&text[..first]);
    for ch in text[first..].chars() {
        if !inbound_unsafe(ch) {
            out.push(ch);
        } else if let Some(notation) = caret(ch) {
            out.push_str(notation);
        } else {
            out.push('\u{fffd}');
        }
    }
    Cow::Owned(out)
}

/// Кап тела входящей станции (F7).
///
/// Причина — не «аккуратность», а радиус: байты в парсер отдаёт `tokio-xmpp`, и
/// единственный легальный хук на потоке (`ServerConnector::type Stream`) не
/// видит границ станций, так что своя рамка по байтам режет законный MAM-дамп
/// (`research/cve-xmpp/code-audit.md`, пункт 10). Режем то, что уже разобрано:
/// память ленты, размер строки в базе и время отрисовки. 64 КиБ — ориентир
/// XEP-0291 §3 для обычного текста; длиннее человек из ленты не прочитает.
pub const MAX_INBOUND_BODY: usize = 64 * 1024;

/// Кап коротких свободных полей: ник, статус, тема. 1 КиБ — потолок
/// resourcepart из RFC 6120 §3.4, а ник участника комнаты есть не что иное, как
/// ресурс: законный ник влезает целиком, режет кап только заведомую дичь.
pub const MAX_INBOUND_FIELD: usize = 1024;

/// Хвост усечённого текста. Короткий и статичный: отъедает место у хвоста, а не
/// дописывается сверху, и потому влезает даже в `MAX_INBOUND_FIELD`.
pub const TRUNCATION_MARK: &str = "…[усечено]";

/// Отрезает от текста всё, что длиннее `limit` байт (F7).
///
/// Инвариант: длина результата НИКОГДА не больше `limit` — метка отъедает место
/// у хвоста. Отсечка обязана стоять на границе знака: `&text[..limit]` на
/// середине `ё` паникует, а паника в тракте разбора — ровно та угроза, для
/// которой заведён надзор F9.
///
/// [`Cow`], как и [`scrub_inbound`]: текст внутри капа не копируется.
pub fn cap_inbound(text: &str, limit: usize) -> Cow<'_, str> {
    if text.len() <= limit {
        return Cow::Borrowed(text);
    }
    // Метка отъедает место у хвоста: инвариант «не больше limit» важнее, чем
    // «сохранилось столько текста, сколько влезло».
    let mut cut = limit - TRUNCATION_MARK.len();
    // Отсечка обязана стоять на границе знака: `&text[..cut]` посередине `ё`
    // паникует, а паника в тракте — ровно та угроза, для которой заведён F9.
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(limit);
    out.push_str(&text[..cut]);
    out.push_str(TRUNCATION_MARK);
    Cow::Owned(out)
}

/// Чистит удалённый текст ВНУТРИ события. Вызывается ровно один раз — на входе
/// в TUI (`App::handle_xmpp_event`), до того как строка уедет в буфер, в базу
/// и в уведомление: дальше по тракту обязан лежать тот же текст, что показано.
///
/// Специально не трогает:
/// * [`XmppEvent::SearchResult`] — строки приходят из НАШЕЙ базы, а она уже
///   наполнена вычищенным; плюс `body_hl` несёт маркеры FTS5 `U+0001`/`U+0002`,
///   которые каретная нотация съела бы вместе с разметкой совпадений;
/// * [`XmppEvent::Iq`] — глубокая чужая структура; ростер приходит отдельным
///   событием (чищится), а отказ IQ — через `MamError`/`Error`;
/// * [`XmppEvent::ChatState`], `ChatMarker`, `show` у присутствия — слова
///   протокола из конечного набора, а не свободный текст.
pub fn scrub_event(event: &mut XmppEvent) {
    fn apply(text: &mut String, limit: usize, what: &str) {
        if let Cow::Owned(scrubbed) = scrub_inbound(text) {
            *text = scrubbed;
        }
        if let Cow::Owned(cut) = cap_inbound(text, limit) {
            tracing::warn!(
                "{what} в {} байт усечён до {} байт: отправитель прислал \
                 больше, чем протокол отвёл этому полю",
                text.len(),
                limit
            );
            *text = cut;
        }
    }
    /// Тело станции — единственное по-настоящему свободное поле (кап F7).
    fn clean(text: &mut String) {
        apply(text, MAX_INBOUND_BODY, "тело станции");
    }
    /// Ник, статус, тема: поля, которым протокол отвёл куда меньше места.
    fn field(text: &mut String) {
        apply(text, MAX_INBOUND_FIELD, "поле станции");
    }
    fn maybe_field(text: &mut Option<String>) {
        if let Some(text) = text.as_mut() {
            field(text);
        }
    }
    fn list(items: &mut Vec<String>) {
        for item in items {
            clean(item);
        }
    }

    match event {
        XmppEvent::Message(msg, _, _) => {
            for body in msg.bodies.values_mut() {
                clean(body);
            }
            for subject in msg.subjects.values_mut() {
                clean(subject);
            }
        }
        XmppEvent::OwnMessage { body, .. } => clean(body),
        XmppEvent::Presence(pres, _) => {
            for status in pres.statuses.values_mut() {
                field(status);
            }
        }
        XmppEvent::RoomMessage { nick, body, .. } => {
            field(nick);
            clean(body);
        }
        XmppEvent::RoomPresence {
            nick,
            jid,
            affiliation,
            role,
            ..
        } => {
            field(nick);
            maybe_field(jid);
            maybe_field(affiliation);
            maybe_field(role);
        }
        XmppEvent::RoomTopic { nick, topic, .. } => {
            field(nick);
            field(topic);
        }
        XmppEvent::RoomNick { nick, .. } => field(nick),
        XmppEvent::RoomNickRefused {
            nick, reason, retry, ..
        } => {
            field(nick);
            field(reason);
            maybe_field(retry);
        }
        XmppEvent::RoomOccupantRenamed {
            old_nick, new_nick, ..
        } => {
            field(old_nick);
            field(new_nick);
        }
        XmppEvent::Roster { items } => {
            for item in items {
                maybe_field(&mut item.name);
                list(&mut item.groups);
            }
        }
        XmppEvent::MoodReceived { mood, text, .. } => {
            clean(mood);
            maybe_field(text);
        }
        XmppEvent::MamError { reason, .. } => clean(reason),
        // Причина прилетает из разбора чужого блоба: какие именно байты
        // попадут в текст ошибки OpenPGP — дело библиотеки, не наше.
        XmppEvent::OxUndecryptable { reason, .. } => clean(reason),
        // Причина отказа — наш текст плюс сообщение rPGP: библиотечному
        // тексту об ошибке в терминале делать нечего.
        XmppEvent::OxEncryptRefused { reason, .. } => clean(reason),
        // `detail` PEP-запроса — текст отказа сервера (`stanza_error_reason`)
        // или наша строка; чужую причину чистим, как любое поле из сети.
        XmppEvent::OxKeysFetched { detail, .. } => clean(detail),
        // Причина отказа импорта/republish — текст rPGP или сервера: чужие
        // байты в терминале, чищим как любого гостя из сети.
        XmppEvent::OxKeyImported { detail, .. }
        | XmppEvent::OxKeyRepublished { detail, .. }
        | XmppEvent::OxKeyPublished { detail, .. } => clean(detail),
        XmppEvent::Disconnected(reason) => clean(reason),
        XmppEvent::Error(reason) => clean(reason),
        XmppEvent::StanzaLogged { stanza } => clean(stanza),
        // Остальные варианты не несут текста из сети либо несут только наш
        // собственный. Перечислены явно: новый вариант обязан будет сам
        // решить, чищается он или нет, а не молча попасть в `_`.
        XmppEvent::Connected { .. }
        | XmppEvent::MamRowKnown { .. }
        | XmppEvent::Iq(_)
        | XmppEvent::ChatState { .. }
        | XmppEvent::MessageReceipt { .. }
        | XmppEvent::ChatMarker { .. }
        | XmppEvent::SearchResult { .. }
        | XmppEvent::MamFinished { .. }
        // Курсоры внутри отчёта — те же `rsm_after`/`rsm_first`, что уже едут в
        // `MamFinished` и там не чистятся; строка прогресса — наша собственная.
        | XmppEvent::MamWalkStepped { .. }
        | XmppEvent::MamPrefs { .. }
        | XmppEvent::OxSignature { .. }
        | XmppEvent::SmStatus { .. }
        | XmppEvent::OxStatus { .. }
        | XmppEvent::OxKeyCached { .. }
        | XmppEvent::OxKeyChanged { .. }
        | XmppEvent::OxKeyTrusted { .. }
        | XmppEvent::OxKeyForgotten { .. }
        | XmppEvent::OxEncryptSet { .. }
        | XmppEvent::OxKeyStoreStatus { .. }
        | XmppEvent::OxEncryptUnencrypted { .. }
        | XmppEvent::TofuChallenge { .. }
        | XmppEvent::RosterRemove { .. }
        | XmppEvent::RosterItemRemoved { .. }
        | XmppEvent::BookmarksUpdated { .. }
        | XmppEvent::FileTransfer(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_esc_становится_каретной_нотацией() {
        assert_eq!(scrub_inbound("a\u{1b}[31m"), "a^[[31m");
    }

    #[test]
    fn test_bel_становится_каретной_нотацией() {
        assert_eq!(scrub_inbound("hello\u{7}world"), "hello^Gworld");
    }

    #[test]
    fn test_nul_становится_каретной_нотацией() {
        assert_eq!(scrub_inbound("a\0b"), "a^@b");
    }

    #[test]
    fn test_del_становится_каретной_нотацией() {
        assert_eq!(scrub_inbound("a\u{7f}b"), "a^?b");
    }

    #[test]
    fn test_табуляция_переживает_чистку() {
        assert_eq!(scrub_inbound("a\tb"), "a\tb");
    }

    #[test]
    fn test_перенос_строки_переживает_чистку() {
        assert_eq!(scrub_inbound("a\nb"), "a\nb");
    }

    #[test]
    fn test_возврат_каретки_гасится() {
        assert_eq!(scrub_inbound("abc\rdef"), "abc^Mdef");
    }

    #[test]
    fn test_c1_заменён_на_заместителя() {
        assert_eq!(scrub_inbound("a\u{9b}0m"), "a\u{fffd}0m");
    }

    #[test]
    fn test_двунаправленные_ограничители_заменены() {
        assert_eq!(
            scrub_inbound("a\u{202e}b\u{2066}c"),
            "a\u{fffd}b\u{fffd}c"
        );
    }

    #[test]
    fn test_направление_арабского_текста_не_трогается() {
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}\u{200f}";
        assert_eq!(scrub_inbound(arabic), arabic);
    }

    #[test]
    fn test_чистый_текст_возвращается_без_копии() {
        assert!(
            matches!(scrub_inbound("привет, мир"), Cow::Borrowed(_)),
            "чистое тело не должно копироваться"
        );
    }

    #[test]
    fn test_грязный_текст_возвращается_копией() {
        assert!(
            matches!(scrub_inbound("a\u{7}b"), Cow::Owned(_)),
            "тело с BEL должно вернуться новой строкой"
        );
    }

    #[test]
    fn test_ни_один_управляющий_знак_из_корпуса_не_переживает_чистку() {
        for case in crate::corpus::cases() {
            let clean = scrub_inbound(&case.body);
            for ch in clean.chars() {
                assert!(
                    !inbound_unsafe(ch),
                    "кейс {}/{} пропустил U+{:04X}",
                    case.group,
                    case.name,
                    ch as u32
                );
            }
        }
    }

    #[test]
    fn test_хвост_корпуса_остаётся_на_месте() {
        for (idx, case) in crate::corpus::cases().iter().enumerate() {
            let body = case.body_with_tail(idx);
            let clean = scrub_inbound(&body);
            let marker = crate::corpus::tail_marker(idx);
            assert!(
                clean.ends_with(&marker),
                "кейс {}/{} потерял хвост: {clean:?}",
                case.group,
                case.name
            );
        }
    }

    // ---- F7: кап входящего текста (Ш8) ----

    #[test]
    fn test_гигантское_тело_не_больше_капа() {
        let giant = "A".repeat(MAX_INBOUND_BODY * 4);
        let cut = cap_inbound(&giant, MAX_INBOUND_BODY);
        assert!(
            cut.len() <= MAX_INBOUND_BODY,
            "усечённое тело весит {} байт — капа больше",
            cut.len()
        );
    }

    #[test]
    fn test_метка_усечения_остаётся_на_конце() {
        let giant = "B".repeat(MAX_INBOUND_BODY + 7);
        let cut = cap_inbound(&giant, MAX_INBOUND_BODY);
        assert!(
            cut.ends_with(TRUNCATION_MARK),
            "усечено {} байт, а метки нет — человек не узнает о потере",
            giant.len() - cut.len()
        );
    }

    #[test]
    fn test_короткое_тело_не_копируется() {
        assert!(
            matches!(cap_inbound("привет, мир", MAX_INBOUND_BODY), Cow::Borrowed(_)),
            "текст внутри капа обязан возвращаться занятым"
        );
    }

    #[test]
    fn test_усечение_не_режет_знак_посередине() {
        // Двухбайтовая `ё` начинается за байт до границы капа: отсечка ровно по
        // `limit` попала бы в середину знака (а `&text[..limit]` на этом месте
        // ещё и паникует).
        let text = format!("{}ёхвост", "a".repeat(MAX_INBOUND_BODY - 1));
        let cut = cap_inbound(&text, MAX_INBOUND_BODY);
        let kept = cut.trim_end_matches(TRUNCATION_MARK);
        assert!(
            kept.len() < MAX_INBOUND_BODY && text.starts_with(kept),
            "отсечка в {} байт не стоит на границе знака",
            kept.len()
        );
    }

    #[test]
    fn test_кап_считается_по_байтам_а_не_по_знакам() {
        let body = "ё".repeat(MAX_INBOUND_FIELD);
        assert!(
            matches!(cap_inbound(&body, MAX_INBOUND_FIELD), Cow::Owned(_)),
            "{} знаков это {} байт — кап по знакам такую реплику пропускает",
            body.chars().count(),
            body.len()
        );
    }

    #[test]
    fn test_ник_усекается_капом_поля() {
        let nick = "N".repeat(MAX_INBOUND_FIELD * 3);
        let cut = cap_inbound(&nick, MAX_INBOUND_FIELD);
        assert!(
            cut.len() <= MAX_INBOUND_FIELD,
            "ник в {} байт пережил кап поля",
            cut.len()
        );
    }

    #[test]
    fn test_гигантская_реплика_события_уходит_в_lentu_капанной() {
        let mut event = XmppEvent::RoomMessage {
            room: "room@muc.localhost".into(),
            nick: "alice".into(),
            body: "A".repeat(MAX_INBOUND_BODY * 2),
            stamp: None,
        };
        scrub_event(&mut event);
        let XmppEvent::RoomMessage { body, .. } = event else {
            panic!("событие не должно менять форму");
        };
        assert!(
            body.len() <= MAX_INBOUND_BODY,
            "в ленту уехало тело в {} байт",
            body.len()
        );
    }

    #[test]
    fn test_гигантский_ник_присутствия_капается_до_поля() {
        let mut event = XmppEvent::RoomPresence {
            room: "room@muc.localhost".into(),
            nick: "N".repeat(MAX_INBOUND_FIELD * 4),
            available: true,
            jid: None,
            affiliation: None,
            role: None,
            show: None,
        };
        scrub_event(&mut event);
        let XmppEvent::RoomPresence { nick, .. } = event else {
            panic!("событие не должно менять форму");
        };
        assert!(
            nick.len() <= MAX_INBOUND_FIELD,
            "ник в {} байт прошёл в ленту целиком",
            nick.len()
        );
    }
}
