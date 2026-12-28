//! XMPP-ядро: подключение, SASL, приём/отправка станз.
//!
//! Использует tokio-xmpp 6.0.0 — низкоуровневый XMPP-стек.
//! Цикл событий: client.next().await → Event::Online | Stanza | Disconnected.
//!
//! Ссылки:
//!   - echo_bot.rs: https://gitlab.com/xmpp-rs/xmpp-rs/-/blob/main/tokio-xmpp/examples/echo_bot.rs
//!   - docs: https://docs.rs/tokio-xmpp/6.0.0/tokio_xmpp/

pub mod util;
pub mod ox;

// Ре-экспорт ключевых утилит для обратной совместимости.
pub use util::{bare_key, extract_delay, now_unix, parse_xep0082_stamp, split_muc_from, presence_is_muc, presence_type_name, default_jid, format_ts, format_rfc3339, is_own, archived_peer, extract_iq_error_text, stanza_error_reason};
pub use ox::{KeyStore, OxFetchStep, OxKeyCache, OxKeyOutcome, OxState};
pub use ox::OxContact;

use futures::stream::StreamExt;
use futures::TryFutureExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_xmpp::{connect::DnsConfig, xmlstream::Timeouts, Client, Event};
use xmpp_parsers::{
    iq::{Iq, IqHeader, IqPayload},
    jid::{BareJid, Jid},
    message::{Id, Lang, Message},
    mood::{MoodEnum as MoodVariant, Text as MoodText},
    ns,
    presence::{Presence, Show as PresenceShow, Type as PresenceType},
    stanza::Stanza,
};

use crate::config::{AccountConfig, OxEncryptMode};
use crate::xep_0363::{self, FtCommand, FtEvent};
use crate::xep_0334::{payloads_no_store, stanza_no_store};
use crate::xep_0441::{parse_prefs, prefs_get_xml};
use crate::xep_0313::{
    is_mam_local_copy_id, mam_fin_page, mam_query_to, mam_query_xml, mam_start,
    should_ask_local_copy, stores_in_history, MamQuery,
};
use crate::history::{
    Author, Direction, History, IdKind, MessageId, SearchFilter, SearchResultItem,
};
use crate::xep_0373::{
    build_ox_element, extract_ox_payload, extract_pep_public_key, fingerprint_of_armored,
    ox_incoming, ox_pep_nodes_from_disco_items, ox_payload_from_element, ox_payload_kind,
    ENCRYPTED_STUB_BODY, OxIncoming, OxManager, OxPayloadKind,
};

/// Поисковый кеш на 20 запросов (FIFO). Ключ — строка запроса + фильтры.
use std::sync::LazyLock;
static SEARCH_CACHE: LazyLock<Mutex<SearchCache>> = LazyLock::new(|| Mutex::new(SearchCache::new(20)));

struct SearchCache {
    max_entries: usize,
    map: HashMap<String, Vec<SearchResultItem>>,
    order: VecDeque<String>,
}

impl SearchCache {
    fn new(max_entries: usize) -> Self {
        Self { max_entries, map: HashMap::new(), order: VecDeque::new() }
    }

    fn get(&self, key: &str) -> Option<&Vec<SearchResultItem>> {
        self.map.get(key)
    }

    fn insert(&mut self, key: String, items: Vec<SearchResultItem>) {
        // Clippy `map_entry`: `contains_key` + `insert` — один и тот же ключ
        // ищется дважды. `entry()` здесь не проходит (E0382: `key` нужен ещё и
        // для очереди), поэтому просто `insert` с проверкой `is_some()`.
        // Поведение прежнее: вытеснение одно за вызов, а свежий ключ в `order`
        // ещё не участвует — из очереди уходит старейший.
        if self.map.insert(key.clone(), items).is_some() {
            return;
        }
        if self.map.len() > self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key);
    }

    fn invalidate(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// Ключ кеша — каноническое представление запроса с фильтрами.
fn cache_key(query: &str, filter: &SearchFilter) -> String {
    format!(
        "{}|from={}|after={}|before={}|dir={}",
        query,
        filter.from_jid.as_deref().unwrap_or(""),
        filter.after.map_or(String::new(), |v| v.to_string()),
        filter.before.map_or(String::new(), |v| v.to_string()),
        filter.direction.as_deref().unwrap_or(""),
    )
}

// ---------------------------------------------------------------------------
// События для TUI
// ---------------------------------------------------------------------------

/// Событие XMPP, поступающее в TUI.
#[derive(Debug)]
pub enum XmppEvent {
    Connected { jid: String },
    Disconnected(String),
    /// Входящее сообщение от собеседника. Третье поле — оригинальный Unix
    /// timestamp из `<delay xmlns='urn:xmpp:delay'>` (XEP-0203), если он есть:
    /// так различаются живое сообщение и его архивная/carbon-копия. Третий
    /// аргумент — автор (`from` оригинальной станции, может с ресурсом); каким
    /// ключом заводить под него буфер, решает TUI (`conversation_key`): голый
    /// JID контакта, но полный JID участника комнаты — личное слово по
    /// XEP-0045 §7.5.
    Message(Message, Jid, Option<i64>),
    /// Моё собственное сообщение, о котором клиент узнал от сервера, а не от
    /// пользователя: carbon-копия `<sent/>` с другого ресурса или архивная
    /// копия из MAM. `peer` — собеседник, а не я: раньше такие станзы шли в
    /// `Message` с моим же JID в качестве отправителя, и для них открывался
    /// отдельный буфер «переписка сама с собой». `peer` берётся с ресурсом,
    /// когда станза уходила участнику комнаты (`room@conf/nick`) — это другой
    /// разговор, а не чужое устройство того же контакта.
    OwnMessage { peer: Jid, body: String, stamp: Option<i64> },
    /// Строка архивной страницы, которая уже лежит в истории: показать нечего,
    /// но движок MAM обязан узнать, что сервер на запрос ответил — именно по
    /// штампам строк он доказывает, что интервал над страницей не пуст
    /// (`MamEngine::on_finished`). Молча выбросить такой `<result/>` на уровне
    /// воркера значило объявить «пустоту» там, где архив честно ответил
    /// (живой прогон `p4-muc-ejabberd-arch`, 2026-12-24). `chat` — ключ
    /// разговора ровно тот, что у живых строк: комната для groupchat,
    /// собеседник для личного.
    MamRowKnown { chat: String, stamp: Option<i64> },
    Presence(Presence, Jid),
    Iq(Iq),
    RoomMessage { room: String, nick: String, body: String, stamp: Option<i64> },
    /// Присутствие участника комнаты. `jid`/`affiliation`/`role` — из
    /// `<item/>` нагрузки `muc#user`; `None`, если сервер их не прислал
    /// (`jid` в анонимной комнате не виден никому, кроме модераторов).
    /// `show` — доступность из `<show/>` (XEP-0045 §7.7): слово протокола
    /// (`away`/`chat`/`dnd`/`xa`). `None` означает станцию без `<show/>`,
    /// то есть обычную доступность, а не «статус неизвестен».
    RoomPresence {
        room: String,
        nick: String,
        available: bool,
        jid: Option<String>,
        affiliation: Option<String>,
        role: Option<String>,
        show: Option<String>,
    },
    ChatState { from: Jid, state: String },
    /// Смена темы комнаты (XEP-0045 §8.1): groupchat-станция с `<subject/>`
    /// вместо `<body/>`. `nick` — автор из ресурсной части `from`; первая
    /// тема, которую сервер присылает сразу после входа, приходит без
    /// ресурса — тогда `?`.
    RoomTopic { room: String, nick: String, topic: String },
    /// Ник, которым мы сами стоим в комнате. Объявляет **сервер** — своей
    /// presence-станцией с кодом 110 (XEP-0045 §7.2.2), — а не клиент при
    /// входе: гипотеза о нике врёт при `409 conflict` и при 210, когда сервис
    /// сам поправил имя. Снимается при выходе (`nick` пустой). Нужен режиму
    /// нотификаций `muc = "mentions"`: только воркер видит станцию, которой
    /// нас представили, а `App` обязан понимать, обратились к нему или к
    /// соседям.
    RoomNick { room: String, nick: String },
    /// Сервер отверг наш ник в комнате (XEP-0045 §7.6): `nick` — отвергнутое
    /// имя, `reason` — условие отказа и серверное пояснение, `retry` — имя,
    /// которое клиент отправил следующим (`None` — пробовать больше нечего или
    /// перебор бестолков: `not-acceptable` предписывает ник аффилиацией).
    /// Прежний путь вёл такой отказ в буфер статуса, где его никто не искал.
    RoomNickRefused {
        room: String,
        nick: String,
        reason: String,
        retry: Option<String>,
    },
    /// Участник комнаты переименовался (XEP-0045 §7.6): сервис шлёт
    /// `unavailable` от прежнего ника с кодом 303 и новым именем в `item/@nick`.
    /// `old_nick` — resource этой станции, `new_nick` — имя из `<item/>`. Это
    /// не уход: присутствие того же участника придёт следом под новым именем,
    /// поэтому список надо переписать на месте — иначе человек потеряет и
    /// порядок, и выделение, а в логе прочтёт «left».
    RoomOccupantRenamed {
        room: String,
        old_nick: String,
        new_nick: String,
    },
    /// Подтверждение доставки (XEP-0184).
    MessageReceipt { id: String, from: Jid },
    /// Отметка о прочтении (XEP-0333): `<received/>`, `<displayed/>`,
    /// `<acknowledged/>` указывают, что сообщение `marker_id` дошло,
    /// показано пользователю или получило ответ. Приходит из carbons
    /// без body, когда контакт прочитал сообщение на другом устройстве.
    ChatMarker { from: Jid, marker: String, marker_id: Option<String> },
    /// Результат поиска по истории.
    SearchResult {
        query: Option<String>,
        /// Структурированные результаты с highlight-маркерами.
        items: Vec<SearchResultItem>,
        /// Текстовые строки (MAM-ошибки с query: None идут в статус-буфер).
        lines: Vec<String>,
    },
    /// Результат MAM-обхода, решённый соединением (Ш25): шаг проводного
    /// автомата по `<fin/>`, сегмент, страницы которого доиграли, и сам автомат
    /// в том состоянии, в котором он остался на проводе.
    ///
    /// Шлётся НЕПОСРЕДСТВЕННО перед [`Self::MamFinished`] того же `<fin/>` —
    /// канал один и неограниченный, значит движок в приложении успеет принять
    /// шаг до того, как его спросят о политике. Пока обход жив, движок сам не
    /// шагает: второй автомат на том же `<fin/>` считал тот же ход по совпадению
    /// входных данных и молчал бы только благодаря глушению команд по ключу.
    MamWalkStepped {
        target: Jid,
        report: Box<crate::mam::WireReport>,
    },
    /// MAM-выгрузка завершена (финишный IQ).
    /// `complete` — полный ли архив отдан; `target` — JID, для которого
    /// запрашивалась история (если известен); `stable` — `false`, если сервер
    /// предупредил, что результаты могут измениться (`<fin stable='false'/>`,
    /// XEP-0313 §4.2).
    MamFinished { complete: bool, target: Option<Jid>, rsm_after: Option<String>, rsm_first: Option<String>, stable: bool },
    /// Сервер отверг MAM-запрос: `reason` — условие ошибки
    /// (`service-unavailable`, `item-not-found`, …) или `<text/>` от сервера.
    /// Сорта условий держит RFC 6120 §8.3.3 — XEP-0313 называет из них только
    /// `item-not-found` (§4.1, §4.3).
    /// Отличается от [`Self::MamFinished`] тем, что архив не отдавался вовсе:
    /// помечать его загруженным или исчерпанным нельзя.
    MamError { target: Option<Jid>, reason: String },
    /// Предпочтения архивации сервера (XEP-0441): ответ на `<iq type='get'>`
    /// с `<prefs/>`, который соединение шлёт при каждом коннекте. Нужны затем,
    /// что MAM не различает «архив пуст» и «этот разговор не архивируется» —
    /// а для человека это «нечего читать» и «тут ничего не сохранится».
    MamPrefs { prefs: crate::xep_0441::MamPrefs },
    /// Настроение контакта (XEP-0107).
    MoodReceived { from: Jid, mood: String, text: Option<String> },
    /// Результат OX-верификации входящего сообщения (XEP-0373).
    OxSignature { from: Jid, valid: bool, fingerprint: Option<String> },
    /// В `<openpgp>` лежит шифротекст, который нечем прочесть (XEP-0373): нет
    /// нужного ключа, блоб битый, ключ собеседника не совпадает с шифрованным.
    /// Тело остаётся заглушкой, `reason` — человеку в статус-буфер.
    OxUndecryptable { from: Jid, reason: String },
    /// Исходящее сообщение НЕ отправлено политикой (XEP-0373): `encrypt =
    /// "always"`, а открытого ключа собеседника нет — или шифрование сорвалось.
    /// Молчаливый plaintext здесь был бы ровно той ложью, ради которой `always`
    /// и включают: человек ждёт отказа, а не утечки.
    OxEncryptRefused { jid: Jid, reason: String },
    /// При `encrypt = "auto"` ключ собеседника не найден, и тело ушло открытым.
    /// TUI говорит об этом не чаще раза на контакт — иначе лента авто-режима
    /// превращается в одну повторяющуюся строку.
    OxEncryptUnencrypted { jid: Jid },
    /// TOFU (XEP-0373): отпечаток ключа контакта изменился. Старый ключ
    /// сохранён и остаётся подтверждённым, новый лёг на диск, но не заслужил:
    /// шифрование контакту остановлено до подтверждения (`/ox trust`).
    OxKeyChanged { jid: Jid, old: String, new: String },
    /// Статус Stream Management (XEP-0198).
    SmStatus { active: bool, resumed: bool },
    /// Статус OpenPGP для XMPP (XEP-0373).
    OxStatus { active: bool, fingerprint: Option<String> },
    /// Ключ контакта добавлен в кэш проверки подписей.
    OxKeyCached { jid: String, fingerprint: String },
    /// Итог PEP-запроса ключей собеседника (XEP-0373 §4: `/ox fetch`,
    /// автозапрос перед шифрованием). `fetched` — сколько ключей легло в
    /// хранилище; `detail` — почему не легло (пусто при успехе). Причины —
    /// человеку в статус-буфер, а не в `debug!`: «ключ не нашёлся» и «сервер
    /// не отвечает на disco» для человека выглядят одинаково молчаливо.
    OxKeysFetched { jid: Jid, fetched: usize, detail: String },
    /// Итог ручного импорта ключа (`/ox import`). `fingerprint` пуст при
    /// отказе; `detail` — причина отказа (пусто при успехе).
    OxKeyImported { jid: Jid, fingerprint: String, detail: String },
    /// Результат `/ox trust`: подтверждённый отпечаток либо объяснение, что
    /// подтверждать было нечего.
    OxKeyTrusted { jid: Jid, confirmed: Option<String> },
    /// Результат `/ox forget`: сколько ключей было снесено (0 — память-only
    /// запись либо контакта вовсе не было).
    OxKeyForgotten { jid: Jid, removed: usize },
    /// Режим шифрования изменён командой: `contact` — `None` для аккаунтного
    /// (`/ox encrypt <режим>`) и `Some` для персонального. `mode` — строка
    /// `"off"|"auto"|"always"`, `"reset"` для снятия персонального.
    OxEncryptSet { contact: Option<Jid>, mode: String },
    /// Снимок хранилища ключей для TUI (`/ox keys`): контакты `contacts.json`
    /// в алфавитном порядке.
    OxKeyStoreStatus { available: bool, contacts: Vec<crate::xmpp::ox::OxContact> },
    /// Результат `/ox republish <jid>`: чужой импортированный ключ опубликован
    /// от нашего имени в его PEP-узел, чтобы контакт достал его через PEP.
    OxKeyRepublished { jid: Jid, ok: bool, detail: String },
    /// Вердикт публикации ключа в PEP (XEP-0373 §4.1): ответ сервера на
    /// запрос с id `ox-pub-<fpr>`. Раньше успех объявлялся в момент отправки
    /// IQ — пока сервер отклонял узел, лог вовсю рапортовал «published».
    OxKeyPublished { fpr: String, ok: bool, detail: String },
    /// TOFU: запрос подтверждения отпечатка сертификата сервера.
    /// TUI должен показать диалог и ответить TofuResponse.
    TofuChallenge { host: String, fingerprint: String },
    /// Пришёл ответ на IQ-roster (RFC 6121): полный список контактов с
    /// группами. TUI заменяет или дополняет им presence-построенный список.
    /// При push-обновлении приходит один элемент (добавление/изменение).
    Roster { items: Vec<RosterItem> },
    /// Контакт удалён из ростера (подтверждение отправки remove-IQ).
    /// TUI выполняет локальную зачистку: буфер, SQLite-история.
    RosterRemove { jid: String },
    /// Ростер-пуш принёс `subscription='remove'` (RFC 6121 §2.5.2, успех
    /// удаления сервер раздаёт push-ом по §2.1.6): запись удалили на сервере —
    /// чаще всего с другого клиента. В отличие от
    /// [`XmppEvent::RosterRemove`] это не ответ на нашу команду, поэтому
    /// зачищается только ростер: чат и история переписки остаются.
    RosterItemRemoved { jid: String },
    /// Список PEP-букмарков (XEP-0402) обновлён.
    BookmarksUpdated { items: Vec<crate::xep_0402::Bookmark> },
    /// Событие файлообмена (HTTP Upload / IBB).
    FileTransfer(FtEvent),
    /// `/rawxml`: станция, пришедшая с сервера, обратно в XML — одной строкой
    /// (переносы внутри текста показаны как `\n`, иначе станция разъехалась бы
    /// по строкам буфера и сбила построчное окно). Присылается, только пока
    /// тумблер включён; стрелку направления рисует TUI — здесь голый протокол.
    StanzaLogged { stanza: String },
    Error(String),
}

/// Контакт из IQ-ростера (RFC 6121 §2.1).
#[derive(Debug, Clone)]
pub struct RosterItem {
    pub jid: String,
    pub name: Option<String>,
    pub groups: Vec<String>,
}

// ---------------------------------------------------------------------------
// Команды управления XMPP-соединением
// ---------------------------------------------------------------------------

/// Команда из TUI в XMPP-задачу.
#[derive(Debug)]
pub enum XmppCommand {
    /// Тело, уезжающее в сеть. `groupchat` — разговор идёт в комнате: станция
    /// обязана быть `type='groupchat'` (XEP-0045 §7.4), иначе комната её не
    /// ретранслирует. Про буфер адресата знает только TUI, поэтому решение
    /// приезжает вместе с командой, а не выводится из соединения.
    SendMessage {
        to: Jid,
        body: String,
        groupchat: bool,
        /// XEP-0184: предварительно сгенерированный id сообщения.
        /// Если `Some` — body_message использует его вместо next_message_id().
        /// Позволяет UI отследить подтверждение доставки.
        id: Option<String>,
    },
    SendStanza(Stanza),
    /// `/ft s5b-proxy [<jid>|auto]` — пришить/отозвать SOCKS5-прокси
    /// (XEP-0065 §3.2). Пустой аргумент — «покажи, что есть сейчас».
    S5bProxy(String),
    /// `groupchat` — буфер адресата есть комната (`BufferKind::Muc`). Как и у
    /// [`XmppCommand::SendMessage`], про тип беседы знает только TUI, а от типа
    /// зависит атрибут `type` станции (XEP-0085 §5.4 п.3), поэтому решение
    /// приезжает вместе с командой.
    SendChatState {
        to: Jid,
        state: String,
        groupchat: bool,
    },
    /// Вход в комнату (XEP-0045). `nick` — ник, который назвал человек;
    /// `None` значит «не назван», и тогда ник берётся из `[account] nick` —
    /// решение о нике по умолчанию принимает соединение, потому что только
    /// ему доступен аккаунт (см. [`resolve_muc_nick`]).
    JoinRoom { room: String, nick: Option<String> },
    LeaveRoom { room: String },
    /// Сменить собственный ник в комнате (XEP-0045 §7.6). `nick` назван
    /// человеком и уже прошёл проверку TUI: в отличие от
    /// [`Self::JoinRoom`] здесь нечего разрешать — ник по умолчанию есть
    /// всегда, менять его на «как было» бессмысленно.
    ChangeNick { room: String, nick: String },
    /// Сменить тему комнаты (XEP-0045 §8.1). `room` — bare JID комнаты,
    /// станция уходит на него сама: ресурс-ник в адресате серверу не нужен.
    SetTopic { room: String, topic: String },
    /// Поиск по истории сообщений.
    Search { query: String },
    /// Запросить MAM-архив для заданного адресата: голый JID — 1-на-1,
    /// `room@conf` — комната, `room@conf/nick` — приват участника.
    /// `max` — лимит станз (0 = без лимита, серверный умолчание).
    /// `start` — Unix-метка, НАчиная с которой запрашивать (forward-fill).
    /// `end` — Unix-метка, до которой запрашивать (пагинация «ещё раньше»).
    /// `groupchat` — запрос к архиву комнаты (§3.3: он обязан жить на bare-JID
    /// комнаты), а не к личному архиву с фильтром `with` (фильтры — §4.1).
    /// `no_with_filter=true` отключает `<field var='with'>` — запрос по
    /// всему архиву (как логиновый MAM), полезно для gap fill, когда сервер
    /// не возвращает результаты с фильтром по контакту.
    /// `rsm_after` — UID станции, после которой вернуть следующую страницу
    /// (XEP-0059). Если задан, `rsm_before` игнорируется.
    /// `rsm_before == Some("")` → `<before/>` (последняя страница, §2.5).
    /// `rsm_before == Some(cursor)` → `<before>cursor</before>` (назад от курсора).
    RequestMam { to: Jid, max: u32, start: Option<i64>, end: Option<i64>, groupchat: bool, no_with_filter: bool, rsm_before: Option<String>, rsm_after: Option<String> },
    /// Начать MAM-обход силами самого соединения (П.20). `walker` — план
    /// обхода: `first` уходит на провод сразу, а каждая следующая страница —
    /// в тот же момент, когда приходит `<fin/>`, а не тогда, когда GUI-петля
    /// соизволит проснуться от `poll(idle_ms)` (замер 2026-12-26 на localhost:
    /// страница лежит на проводе 2–15 мс, следующая станция уходила через
    /// 220–500 мс — ровно `render_idle_ms`).
    ///
    /// Движок при этом не отключается: он ведёт тот же план в тени и по-прежнему
    /// решает, каким исходом кончить и что показать в ленте. Его продолжения
    /// приезжают сюда же позже и отбрасываются по курсору — см.
    /// [`Self::CancelMamWalk`].
    StartMamWalk {
        to: Jid,
        walker: Box<crate::mam::MamWalker>,
        first: Box<XmppCommand>,
    },
    /// Снять обход с провода: сессия кончилась (или сорвалась) в движке, а
    /// автомат, занесённый [`Self::StartMamWalk`], ещё жив и на следующий
    /// `<fin/>` сам попросил бы страницу, которую никто уже не ждёт.
    /// `jid` — ключ сессии (bare JID); тем же ключом обход и заводится.
    CancelMamWalk { jid: String },
    /// Установить настроение (XEP-0107).
    /// `mood: None` — очистить, `Some("happy")` — установить.
    SetMood { mood: Option<String>, text: Option<String> },
    /// Установить статус присутствия (presence show + status text).
    /// `show: None` — оставить как есть, `Some("chat")` — установить show.
    /// `status: None` — оставить как есть, `Some("text")` — установить текст.
    SetStatus { show: Option<String>, status: Option<String> },
    /// Удалить контакт из ростера и архив с сервера.
    RosterRemove { jid: Jid },
    /// Добавить/обновить запись ростера (RFC 6121 §2.3): `/roster add`,
    /// `rename`, `move`. `subscribe: true` — тот же IQ везёт
    /// `ask='subscribe'` (§2.3.3), и подписка заводится сервером сама:
    /// второй станза-ход открыл бы окно, в котором ростер уже прилетел
    /// пушем, а подписки ещё нет.
    RosterSet {
        jid: String,
        name: Option<String>,
        groups: Vec<String>,
        subscribe: bool,
    },
    /// Опубликовать/обновить PEP-букмарк (XEP-0402).
    PublishBookmark {
        room: String,
        name: Option<String>,
        nick: Option<String>,
        password: Option<String>,
        autojoin: bool,
    },
    /// Удалить PEP-букмарк по JID комнаты.
    RetractBookmark { room: String },
    /// Запросить список букмарков с сервера.
    RequestBookmarks,
    PublishOxKey,
    /// Достать публичные ключи OpenPGP контакта через PEP (XEP-0373 §4):
    /// disco#items на его bare JID → pubsub items по узлам `public-keys:<fpr>`.
    /// Исходит из `/ox fetch` и из автозапроса перед первым шифрованием.
    FetchOxKeys(Jid),
    /// Импортировать публичный ключ контакта вручную (`/ox import`): `armored`
    /// TUI прочитал из файла сам — XMPP-задача за файлами не ходит.
    ImportOxKey { to: Jid, armored: String },
    /// Поставить свой секретный ключ (`/ox import --secret`): `bytes` — как
    /// вынес gpg, armor или бинарь; `force` — согласие перезаписать другой
    /// ключ. Менеджер живёт в движке, потому что с этого момента им подписывать.
    ImportOxSecretKey { bytes: Vec<u8>, force: bool },
    /// Подтвердить кандидата TOFU (`/ox trust`).
    TrustOxKey(BareJid),
    /// Забыть ключ контакта (`/ox forget`): диск, память, TOFU-ожидание.
    ForgetOxKey(BareJid),
    /// Снимок хранилища для `/ox keys` — ответ приедет как OxKeyStoreStatus.
    ListOxKeys,
    /// Сменить аккаунтный режим шифрования (`/ox encrypt <режим>`).
    SetOxEncrypt(OxEncryptMode),
    /// Персональный режим (`Some`) или снятие исключения (`None`) —
    /// `/ox encrypt <режим> <jid>` / `/ox encrypt reset <jid>`.
    SetOxContactEncrypt { bare: BareJid, mode: Option<OxEncryptMode> },
    /// Опубликовать сохранённый ключ контакта в его PEP-узел (`/ox republish`).
    RepublishOxKey(BareJid),
    /// Команда файлообмена (HTTP Upload / IBB).
    FileTransfer(FtCommand),
    /// Ответ пользователя на TOFU-вызов (TofuChallenge).
    TofuResponse { host: String, accept: bool },
    /// `/rawxml`: включить или выключить перехват входящих станций. Флаг живёт
    /// здесь, в модуле соединения, а не в `App`: читает его воркер, а ему
    /// состояние TUI недоступно.
    SetStanzaLog { on: bool },
    Disconnect,
}

// ---------------------------------------------------------------------------
// CommandBus — шина команд из TUI в XMPP-задачу
// ---------------------------------------------------------------------------

/// Отправитель команд XMPP. Позволяет подменять `mpsc::UnboundedSender` на
/// `TestCommandBus` в тестах.
pub trait CommandBus: Send + std::fmt::Debug {
    fn send(&self, cmd: XmppCommand);
}

impl CommandBus for mpsc::UnboundedSender<XmppCommand> {
    fn send(&self, cmd: XmppCommand) {
        let _ = self.send(cmd);
    }
}

#[cfg(test)]
pub mod mock {
    use super::*;

    /// CommandBus, сохраняющий команды в вектор для проверки.
    #[derive(Debug, Default)]
    pub struct TestCommandBus {
        /// Все команды, отправленные через `send`.
        pub sent: std::sync::Mutex<Vec<XmppCommand>>,
    }

    impl TestCommandBus {
        pub fn new() -> Self {
            Self::default()
        }
    }

    impl CommandBus for TestCommandBus {
        fn send(&self, cmd: XmppCommand) {
            self.sent.lock().unwrap().push(cmd);
        }
    }
}

/// Аварийный ник комнаты: последний уровень, когда не назван ни ник команды,
/// ни `[account] nick`, ни вытащить логин аккаунта не из чего.
///
/// Раньше это был ник по умолчанию для всех — и в комнате он опознавался как
/// бот, а не как человек.
const DEFAULT_MUC_NICK: &str = "xmpp-tui";

/// Логин аккаунта — локал-часть JID (`sss@host/laptop` → `sss`).
///
/// Ни ресурс, ни хост в ник не попадают: `room/sss@host` сервер прочтёт как
/// ник «sss@host», а это не ник, а половина адреса.
/// `None` — голый домен или пустая локал-часть: с пустым ником `{room}/` в
/// JID не разбирается вовсе.
pub(crate) fn jid_localpart(raw: &str) -> Option<&str> {
    let bare = raw.split('/').next().unwrap_or(raw);
    let (local, _domain) = bare.split_once('@')?;
    let local = local.trim();
    (!local.is_empty()).then_some(local)
}

/// Разрешить ник для входа в комнату: команда → ник закладки этой комнаты →
/// `[account] nick` → логин аккаунта → аварийный литерал.
///
/// Порядок важен: ник — свойство аккаунта, а конфиг аккаунта виден только
/// здесь, поэтому `/join room@conf` без аргумента-ника обязан прийти сюда
/// пустым, а не с придуманным TUI значением. До 2026-12-09 `account.nick` не
/// читал никто, и ключ, обещанный в документации, не работал ни в TUI, ни в
/// управляющем сокете.
///
/// Закладка стоит выше ника аккаунта: она про одну конкретную комнату (её же
/// и публикуем, приняв ник от сервера — `BookmarkEngine::set_nick`), а
/// `[account] nick` про все сразу. До 2026-12-22 закладку при входе не
/// спрашивали вовсе, и комната, где человек закреплён за другим ником,
/// отвечала на вход чужим именем.
///
/// Пустая строка (или одна whitespace) — то же, что не задано: `{room}/` в
/// JID не разбирается, а входить в комнату с ником «пробел» нечестно.
fn resolve_muc_nick<'a>(
    cmd: Option<&'a str>,
    bookmark_nick: Option<&'a str>,
    account_nick: Option<&'a str>,
    jid_local: Option<&'a str>,
) -> &'a str {
    let named = |s: Option<&'a str>| s.map(str::trim).filter(|v| !v.is_empty());
    // Логин стоит выше `[account] nick`: тот часто остаётся экземпляровским
    // «xmpp-tui» и прятал в комнатах настоящее имя человека. Закладка всё же
    // важнее — она про конкретную комнату.
    named(cmd)
        .or_else(|| named(bookmark_nick))
        .or_else(|| named(jid_local))
        .or_else(|| named(account_nick))
        .unwrap_or(DEFAULT_MUC_NICK)
}

/// Станция входа в комнату (XEP-0045 §7.2.1): availability на `room/ник` плюс
/// `<x xmlns='muc'/>`. Без нагрузки станция — обычный presence контакта, и
/// сервис её как вход не прочтёт.
///
/// Билдер один на три места входа (команда, автоджойн по закладкам, автоджойн
/// по PEP-уведомлению): раньше станция собиралась в каждом копипастой, и
/// правка протокола требовала вспомнить все три.
fn muc_join_presence(to: Jid) -> Presence {
    let mut pres = Presence::new(PresenceType::None);
    pres.to = Some(to);
    pres.payloads
        .push(minidom::Element::builder("x", ns::MUC).build());
    pres
}

/// Станция смены ника в комнате (XEP-0045 §7.6): availability на новый
/// occupant JID и **без** нагрузки `muc`. С нею сервис прочтёт станцию как
/// повторный вход — и ответит `409 conflict` на ник, который уже наш.
fn nick_change_presence(to: Jid) -> Presence {
    let mut pres = Presence::new(PresenceType::None);
    pres.to = Some(to);
    pres
}

/// Ответ на входящий `presence type='subscribe'` (RFC 6121 §3.2.1):
/// подтверждаем (`subscribed`) и просим подписку взамен (`subscribe`) —
/// без встречной подписки мы сами никогда не увидим присутствие пира.
/// Запросы, приехавшие на собственный адрес (со второго ресурса аккаунта),
/// игнорируются: сервер разбирается с ними сам.
fn subscription_replies(pres: &Presence, from: &Jid, local_jid: &str) -> Vec<Presence> {
    if pres.type_ != PresenceType::Subscribe {
        return Vec::new();
    }
    if from.to_bare().to_string() == local_jid {
        return Vec::new();
    }
    let mut yes = Presence::new(PresenceType::Subscribed);
    yes.to = Some(from.clone());
    let mut back = Presence::new(PresenceType::Subscribe);
    back.to = Some(from.to_bare().into());
    vec![yes, back]
}

/// Implicit-подписка на присутствие (RFC 6121 §3.2): первый личный чат от
/// контакта — достаточный повод попросить его presence: `/subscribe` у
/// клиента нет, а без подписки сервер не присылает ни `show`, ни `<status/>`.
/// Только `chat`/`normal` станции (комнаты и PEP-заголовки — не собеседники)
/// и не чаще одной просьбы на bare-адрес: отметка живёт до `unsubscribed`.
fn implicit_subscribe(
    msg: &Message,
    from: &Jid,
    local_jid: &str,
    wanted: &mut HashSet<String>,
) -> Option<Presence> {
    if !matches!(
        msg.type_,
        xmpp_parsers::message::MessageType::Chat
            | xmpp_parsers::message::MessageType::Normal
    ) {
        return None;
    }
    from.node()?;
    let bare = from.to_bare();
    if bare.to_string() == local_jid {
        return None;
    }
    if !wanted.insert(bare.to_string()) {
        return None;
    }
    let mut pres = Presence::new(PresenceType::Subscribe);
    pres.to = Some(bare.into());
    Some(pres)
}

// ---------------------------------------------------------------------------
// XmppClient — публичный интерфейс
// ---------------------------------------------------------------------------

/// XMPP-клиент. Запускается в отдельной tokio-задаче.
pub struct XmppClient {
    pub cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    pub history: Arc<Mutex<History>>,
}

impl XmppClient {
    /// Создать и запустить XMPP-клиент для заданного аккаунта.
    ///
    /// `initial_show` и `initial_status` — show/status для первоначального
    /// presence (восстанавливается из сохранённого состояния или конфига).
    /// `initial_mood_name`/`initial_mood_text` — настроение (XEP-0107) для
    /// вкладывания в исходящие сообщения.
    pub fn spawn(
        account: AccountConfig,
        password: String,
        history: Arc<Mutex<History>>,
        initial_show: Option<String>,
        initial_status: Option<String>,
        initial_mood_name: Option<String>,
        initial_mood_text: Option<String>,
    ) -> (Self, mpsc::UnboundedReceiver<XmppEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        // Читателю файла (Ш27) нужен свой конец того же канала: он доносит
        // уже загруженный байты-вариант команды в общую очередь.
        let ft_cmd_tx = cmd_tx.clone();

        let history_clone = history.clone();
        tokio::spawn(async move {
            // Паника внутри разбора станции не должна превращать клиента в
            // «TUI живой, сообщений нет»: надзор ловит её, докладывает и
            // поднимает поток заново — пока хватает бюджета подряд идущих.
            // Всё нужное попытке живёт в `Attempt` у надзора, а не в замыкании:
            // иначе паника унесла бы с собой и канал команд, и настройки.
            let attempt = Attempt {
                account: &account,
                password: &password,
                event_tx: &event_tx,
                cmd_rx,
                cmd_tx: ft_cmd_tx,
                history,
                initial_show,
                initial_status,
                initial_mood_name,
                initial_mood_text,
            };
            let supervisor = supervise(
                attempt,
                run_attempt,
                |msg| {
                    tracing::error!("{msg}");
                    let _ = event_tx.send(XmppEvent::Error(msg));
                },
            );
            let _ = supervisor.await;
        });

        (Self { cmd_tx, history: history_clone }, event_rx)
    }
}

// ---------------------------------------------------------------------------
// Надзор за XMPP-потоком (F9)
// ---------------------------------------------------------------------------

/// Подряд идущих паник, после которых надзор сдаётся. Пять — не «потерпеть
/// лишнее»: поток, падающий на разборе станции, упадёт и в шестой раз, а
/// бесконечные подъёмы жгут CPU и серверные логи до конца сессии.
const PANIC_BUDGET: u32 = 5;

/// Попытка, прожившая дольше этого, считается удачной: счётчик паник обнуляется.
/// Без этого правила паника раз в сутки со временем сложилась бы в «бюджет» и
/// клиент сдался бы против сервера, который в порядке.
const PANIC_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Что надзор решает после паники.
#[derive(Debug, PartialEq, Eq)]
enum AfterPanic {
    /// Поднять поток ещё раз; `streak` — номер подряд идущей паники, `wait` —
    /// пауза перед подъёмом.
    Retry {
        streak: u32,
        wait: std::time::Duration,
    },
    /// Подряд `streak` паник: молчаливый труп хуже честного отказа, поэтому
    /// окончательный `Error` и остановка.
    GiveUp { streak: u32 },
}

/// Решение надзора: `streak` паник подряд уже видели, последняя прожила
/// `lived`.
fn panic_step(streak: u32, lived: std::time::Duration) -> AfterPanic {
    // Долго живый поток начинает серию заново: паника раз в сутки со временем
    // сложилась бы в «бюджет», и клиент сдался бы против исправного сервера.
    let streak = if lived >= PANIC_STALE_AFTER { 1 } else { streak + 1 };
    // Считается ли последняя паника пятой — здесь: после PANIC_STALE_AFTER
    // попытки подъёмов больше не будет, и пятый раз долбить сервер бессмысленно.
    if streak >= PANIC_BUDGET {
        return AfterPanic::GiveUp { streak };
    }
    // 1, 2, 4, 8 с. Сервер, на котором всё падает, не следует долбить с одной
    // частотой; сдвиг не переполнится — до GiveUp остаётся запас.
    AfterPanic::Retry { streak, wait: std::time::Duration::from_secs(1 << (streak - 1)) }
}

/// Итог надзора.
#[derive(Debug, PartialEq, Eq)]
enum Supervision {
    /// Поток завершился сам (успех либо фатальная ошибка) — надзор не вмешивался.
    Done,
    /// Бюджет исчерпан; `attempts` — сколько попыток сделали.
    GaveUp { attempts: u32 },
}

/// Человекочитаемая причина из payload'а паники (обычно `&str` или `String`).
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "паника без сообщения".to_owned()
    }
}

/// Всё, что нужно одной попытке прожить XMPP-сессию. Это собственность
/// надзора, а не замыкания: после паники всё перечисленное остаётся на месте
/// (в первую очередь — приёмник команд, иначе TUI остались бы живые кнопки, но
/// мёртвый канал), и `run` поднимается заново на тех же данных.
struct Attempt<'a> {
    account: &'a AccountConfig,
    password: &'a str,
    event_tx: &'a mpsc::UnboundedSender<XmppEvent>,
    cmd_rx: mpsc::UnboundedReceiver<XmppCommand>,
    /// Клон передатчика в ту же очередь: читатель пути (Ш27) возвращает
    /// загруженную команду тем же путём, каким её прислал GUI.
    cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    history: Arc<Mutex<History>>,
    initial_show: Option<String>,
    initial_status: Option<String>,
    initial_mood_name: Option<String>,
    initial_mood_text: Option<String>,
}

/// Одна попытка: `run` на полях `Attempt`. Разбор на поля здесь обязателен —
/// `run` одновременно хочет `&mut` приёмник и общие ссылки на остальные, а
/// целиком по `&mut` ему не отдать.
fn run_attempt<'c, 'a>(
    ctx: &'c mut Attempt<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'c>> {
    let Attempt {
        account,
        password,
        event_tx,
        cmd_rx,
        cmd_tx,
        history,
        initial_show,
        initial_status,
        initial_mood_name,
        initial_mood_text,
    } = ctx;
    Box::pin(
        run(
            account,
            password,
            event_tx,
            cmd_rx,
            cmd_tx,
            history,
            initial_show.as_deref(),
            initial_status.as_deref(),
            initial_mood_name.as_deref(),
            initial_mood_text.as_deref(),
        )
        .map_err(|e| format!("XMPP task failed: {e}")),
    )
}

/// Гоняет `attempt` (одна попытка прожить XMPP-сессию до конца), ловя паники.
///
/// `ctx` надзор держит у себя и одалживает попытке на один запуск — отсюда
/// `for<'x>` в сигнатуре: будущее попытки живёт ровно пока одолжено.
///
/// `report` — единственная ниточка к пользователю: всё, что надзор решил,
/// обязательно оборачивается строкой в журнале, иначе перезапуск выглядел бы
/// как нормальная работа.
async fn supervise<Ctx, A>(
    mut ctx: Ctx,
    mut attempt: A,
    mut report: impl FnMut(String),
) -> Supervision
where
    A: for<'x> FnMut(
        &'x mut Ctx,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'x>,
    >,
{
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;

    let mut streak = 0u32;
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        let began = tokio::time::Instant::now();
        match AssertUnwindSafe(attempt(&mut ctx)).catch_unwind().await {
            Ok(Ok(())) => return Supervision::Done,
            Ok(Err(e)) => {
                report(e);
                return Supervision::Done;
            }
            Err(payload) => {
                let reason = panic_text(payload.as_ref());
                match panic_step(streak, began.elapsed()) {
                    AfterPanic::Retry { streak: s, wait } => {
                        streak = s;
                        report(format!(
                            "XMPP-поток упал (паника {s}/{PANIC_BUDGET}): {reason} \
                             — поднимаю через {} с",
                            wait.as_secs()
                        ));
                        tokio::time::sleep(wait).await;
                    }
                    AfterPanic::GiveUp { streak: s } => {
                        report(format!(
                            "XMPP-поток паникует {s}-й раз подряд: {reason} \
                             — больше не поднимаю"
                        ));
                        return Supervision::GaveUp { attempts };
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Внутренняя реализация
// ---------------------------------------------------------------------------

/// Запасной порт для `_xmpp-client._tcp`, когда SRV не ответил (RFC 6120 §3.2.3).
const DEFAULT_XMPP_PORT: u16 = 5222;

/// Адрес сервера по `network.server` / `network.port`.
///
/// Явный `server` отключает SRV-запрос (`NoSrv`), `port` без `server` меняет
/// только запасной порт, когда SRV не найден. Без обоих — стандартный
/// `_xmpp-client._tcp` с fallback 5222, то есть поведение до появления ключей.
fn dns_config(net: &crate::config::NetworkConfig, domain: &str) -> DnsConfig {
    match (&net.server, net.port) {
        (Some(host), port) => DnsConfig::NoSrv {
            host: host.clone(),
            port: port.unwrap_or(DEFAULT_XMPP_PORT),
            resolver: None,
        },
        (None, Some(port)) => DnsConfig::UseSrv {
            host: domain.to_string(),
            srv: "_xmpp-client._tcp".into(),
            fallback_port: port,
            resolver: None,
        },
        (None, None) => DnsConfig::srv_default_client(domain),
    }
}

/// JID для подключения. `account.resource` уходит в bind как есть —
/// `StanzaStream` биндит ресурс из переданного JID, голый JID означает
/// «пусть сервер выберет сам». Битый ресурс — ошибка старта, а не тихая
/// подмена серверным ресурсом.
fn connection_jid(bare: &BareJid, resource: Option<&str>) -> Result<Jid, String> {
    match resource {
        Some(res) => Jid::new(&format!("{bare}/{res}"))
            .map_err(|e| format!("invalid account.resource \"{res}\": {e}")),
        None => Ok(bare.clone().into()),
    }
}

/// Клиент под `network.tls`.
///
/// «required» держит не наша проверка: `StartTlsServerConnector` отвечает
/// `ProtocolError::NoTls`, если сервер не предложил STARTTLS, и на plaintext
/// не съезжает. Plaintext-транспорт существует только потому, что подключена
/// фича `insecure-tcp` — иначе `disabled` было бы невыполнимым обещанием.
///
/// Если `network.tls_pins` непуст, используется
/// [`PinnedStartTlsConnector`](crate::tofu::PinnedStartTlsConnector)
/// вместо стандартного `StartTlsServerConnector`. Если `network.tls_tofu`
/// включён и `tls_pins` пуст, используется
/// [`TofuStartTlsConnector`](crate::tofu::TofuStartTlsConnector).
///
/// Ключ доверия у обоих — **домен JID**
/// ([`tls_trust_key`](crate::tofu::tls_trust_key)), а не хост подключения: им
/// ключуется запись TOFU в базе и тем же именем rustls сверяет сертификат
/// (`network.server`/SRV меняют только TCP-адрес). Это конвенция XMPP, но знать её
/// надо: сертификат обязан быть выпущен на домен учётки, а не на хост, куда вы
/// стучитесь. Ветка пининга требует `Required`/`Opportunistic` — при `Disabled`
/// сертификат не смотрится вовсе, и [`warn_about_tls`] честно говорит об этом
/// вместо видимости строгого режима.
fn build_client(
    dns: DnsConfig,
    account: &AccountConfig,
    jid: Jid,
    password: &str,
    history: Arc<Mutex<History>>,
) -> Client {
    // Таймауты библиотеки — страховка под собственным дозором, а не сам дозор:
    // мёртвый на ACK сокет замечает `PingWatch` в цикле `run` примерно за
    // `PING_INTERVAL × PING_MAX_UNANSWERED` ≈ 80 с. Сюда смотрим на случай,
    // когда цикл `run` до тика не добирается вовсе — например, `send_stanza`
    // встал на переполненной очереди отправки, и `.await` в `select!` не
    // возвращается никогда.
    //
    // Засчитывается здесь только жёсткий тайм-аут: `ReadError::SoftTimeout`
    // воркер глотает (`stanzastream/worker.rs`), а hard-ошибка — это
    // `read_timeout + response_timeout` полной тишины на входе. Дефолтные
    // 300 + 300 давали на это десять минут — ровно то слепое окно, из-за
    // которого П.12 и открыли.
    //
    // 90 с = три интервала пинга: живой поток видит от нас станцию каждые ~30 с
    // (и ответ на неё), так что входящая тишина длиннее трёх интервалов — уже не
    // «серверу нечего сказать», а оборванный транспорт.
    let timeouts = Timeouts {
        read_timeout: PING_INTERVAL * 3,
        response_timeout: PING_RESPONSE_TIMEOUT + std::time::Duration::from_secs(10),
    };

    // TLS-пининг активируется наличием хотя бы одного отпечатка.
    if !account.network.tls_pins.is_empty()
        && matches!(account.network.tls, crate::config::TlsPolicy::Required | crate::config::TlsPolicy::Opportunistic)
    {
        let connector = crate::tofu::PinnedStartTlsConnector::new(dns, account.network.tls_pins.clone());
        return Client::new_with_connector(jid, password, connector, timeouts);
    }

    // TOFU: trust on first use, без явных отпечатков.
    if account.network.tls_tofu
        && matches!(account.network.tls, crate::config::TlsPolicy::Required | crate::config::TlsPolicy::Opportunistic)
    {
        let host = crate::tofu::tls_trust_key(&jid);
        let connector = crate::tofu::TofuStartTlsConnector::new(dns, host, history);
        return Client::new_with_connector(jid, password, connector, timeouts);
    }

    match account.network.tls {
        crate::config::TlsPolicy::Required
        | crate::config::TlsPolicy::Opportunistic => Client::new_starttls(jid, password, dns, timeouts),
        // Свой коннектор, а не `Client::new_plaintext`: тот берёт штатный
        // `TcpServerConnector`, который Nagle не трогает, и plaintext-ветка
        // отставала бы от TLS-веток по транспортной гигиене (см. `tcp_nodelay`).
        crate::config::TlsPolicy::Disabled => {
            let connector = crate::tofu::PlainTcpConnector::new(dns);
            Client::new_with_connector(jid, password, connector, timeouts)
        }
    }
}

/// TLS-политика, о которой пользователь должен узнать не из журнала:
/// `XmppEvent::Error` рисуется в статус-буфере как `⚠ …`.
///
/// `pins` нужны потому, что ветка пининга требует `Required`/`Opportunistic`
/// (`build_client`), а человек об этом не знает: при `tls = "disabled"`
/// непустой `tls_pins` — это не «строгий режим», а ноль проверки.
fn warn_about_tls(
    policy: &crate::config::TlsPolicy,
    pins: &[String],
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) {
    let msg = match policy {
        crate::config::TlsPolicy::Disabled => {
            "TLS disabled by config — credentials and traffic are NOT encrypted".into()
        }
        crate::config::TlsPolicy::Opportunistic => {
            "tls=\"opportunistic\" is served as \"required\": no plaintext fallback".into()
        }
        crate::config::TlsPolicy::Required => return,
    };
    tracing::warn!("{msg}");
    let _ = event_tx.send(XmppEvent::Error(msg));
    if matches!(policy, crate::config::TlsPolicy::Disabled) && !pins.is_empty() {
        let dead = "tls_pins configured but tls = \"disabled\": the certificate is not \
                    checked at all, so the pins cannot apply"
            .to_owned();
        tracing::warn!("{dead}");
        let _ = event_tx.send(XmppEvent::Error(dead));
    }
}

/// Нужен ли человеку TOFU-опрос ещё до соединения: только когда TOFU включён,
/// свои пины человек НЕ задал (иначе работает Pinned-верификатор, и спрашивать
/// не о чём) и TLS вообще включён. Прежняя форма `!pins.is_empty() == false`
/// значила то же самое, но читалась наоборот (F10).
fn tofu_challenge_needed(
    tls: &crate::config::TlsPolicy,
    tls_tofu: bool,
    pins: &[String],
) -> bool {
    tls_tofu
        && pins.is_empty()
        && matches!(
            tls,
            crate::config::TlsPolicy::Required | crate::config::TlsPolicy::Opportunistic
        )
}

/// Счётчик для ID ping-запросов (чтобы не тащить fastrand).
static PING_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Интервал keepalive-пинга (XEP-0199).
///
/// 180 с держались до Ш21 и дали слепое окно в 2,5 минуты, замеренное в
/// прогоне П.12 (разбор в Ш20b): ejabberd убил c2s в 02:04:05, а клиент
/// споткнулся о мёртвый сокет лишь в 02:06:45 — EPIPE на собственной записи,
/// через 160 с после смерти. В простое пинг был единственным пробником, и при
/// интервале в 180 с он к тому же запаздывает: `reset()` отодвигает первый тик
/// на весь интервал от коннекта, так что транспорт успевает умереть раньше.
/// С проверкой ответа короткий интервал дёшев — станция в 60 байт раз в
/// полчаса тишины; длинный дорог, потому что ровно интервалом измеряется
/// время, в течение которого клиент считает мёртвый транспорт живым.
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Бюджет ответа на пинг.
///
/// Заведомо меньше [`PING_INTERVAL`], с запасом в 10 с: следующий тик приходит
/// через `интервал минус δ` (δ — время, которое цикл пробыл в самой ветке
/// отправки и в разборе станз), и равный интервал бюджет съедался бы молча
/// каждый раз, превращая каждый пинг в «промах».
const PING_RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// После скольких пингов без ответа соединение объявляется мёртвым.
///
/// Два, а не один: одиночный промах — это тормозящий сервер или потерянный на
/// пути пакет, и рвать из-за него соединение с ресюмом дороже самого промаха.
/// Два подряд с бюджетом в 20 с — это уже мёртвый транспорт.
const PING_MAX_UNANSWERED: u32 = 2;

/// id нашего пинга в этом событии — или `None`.
///
/// Матч по префиксу, а не по таблице ожидающих: пинг один на соединение, и
/// таблица (`mam_targets`) здесь нужна ровно для того, чтобы её забыть. Отказ
/// (`Iq::Error`) считается ответом наравне с успехом — RFC 6120 §8.3.1
/// возвращает тот же `@id`, а сервер, способный отказать, жив.
fn ping_reply_id(event: &Event) -> Option<String> {
    let Event::Stanza(Stanza::Iq(iq)) = event else {
        return None;
    };
    let id = match iq {
        Iq::Result { id, .. } | Iq::Error { id, .. } => id.as_str(),
        _ => return None,
    };
    id.strip_prefix("ping-").map(|_| id.to_owned())
}

/// id исходящего сообщения.
///
/// Счётчик один на процесс и стартует с нуля, так что без pid два клиента на
/// одном аккаунте выдавали бы одинаковые `xtui-N`. Для ping- и MAM-IQ это
/// безразлично (их id ни с чем не сопоставляются), но `@id` сообщения ложится в
/// `message_ids` и служит ключом дедупа: carbon-копия реплики, ушедшей со
/// второго устройства, попадала на ключ, уже занятый первым, и гасла как
/// дубликат — и из ленты, и из базы. XEP-0359 §2.1 требует, чтобы id был
/// уникален и неизменен «within the scope of the generating XMPP entity», а §3
/// п.1 просит ещё и непредсказуемости: pid и делает это пространство имён моим.
///
/// Генератор один на программу: TUI тоже берёт id здесь ([`crate::app`]). Свой
/// счётчик в TUI дал бы второй источник id с тем же pid, и два нуля из двух
/// счётчиков столкнулись бы уже внутри одного запуска.
pub(crate) fn next_message_id() -> String {
    let n = PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("xtui-{}-{n}", std::process::id())
}

/// Основной цикл XMPP-соединения.
///
/// 1. Получает пароль
/// 2. Создаёт клиента по `account.network` (`build_client`) — без `.await`
/// 3. В цикле обрабатывает события и команды
/// 4. При разрыве — переподключается с экспоненциальной задержкой
///
/// Всё, что переживает перезапуск после паники (F9), здесь занято, а не
/// передано по значению: канал команд живёт у надзора (`supervise`) и
/// передаётся на каждую попытку занятым.
#[allow(clippy::too_many_arguments)] // каналы надзора дороже порога; разбор — `Attempt`
async fn run(
    account: &AccountConfig,
    password: &str,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    cmd_rx: &mut mpsc::UnboundedReceiver<XmppCommand>,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    history: &Arc<Mutex<History>>,
    initial_show: Option<&str>,
    initial_status: Option<&str>,
    initial_mood_name: Option<&str>,
    initial_mood_text: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bare_jid: BareJid = account.jid.parse()?;
    let connect_jid = connection_jid(&bare_jid, account.resource.as_deref())?;
    warn_about_tls(&account.network.tls, &account.network.tls_pins, event_tx);

    // OX (XEP-0373) — инициализация
    let mut ox_state =
        OxState::from_config(bare_jid.as_str(), account.openpgp.enabled, account.openpgp.encrypt);

    // Основной reconnect-цикл
    #[allow(unused_assignments)]
    let mut retry_delay = std::time::Duration::from_secs(1);
    const MAX_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(120);
    // Бюджет keepalive (`PING_INTERVAL`, `PING_RESPONSE_TIMEOUT`,
    // `PING_MAX_UNANSWERED`) живёт на уровне модуля: из него же выводится и
    // `Timeouts` в `build_client`, а два источника одного числа расходятся при
    // первой же правке.

    loop {
        // DNS-конфиг на текущую попытку (един для probe и build_client).
        let dns = dns_config(&account.network, connect_jid.domain().as_ref());

        // ── TOFU: запрос подтверждения перед первым коннектом ──────────────
        let tofu_cancelled = {
            let jid_domain = connect_jid.domain().as_str().to_owned();
            let tofu_needs_confirm = tofu_challenge_needed(
                &account.network.tls,
                account.network.tls_tofu,
                &account.network.tls_pins,
            );

            if !tofu_needs_confirm {
                false // не-TOFU — не блокируем
            } else {
                // «пина нет» и «хранилище не читается» — разные ответы. Во
                // втором случае TOFU не работает вовсе, а спрашивать человека,
                // не чем ли этот отпечаток, — перекладывать на него отказ
                // клиента (F2: раньше ошибка БД выглядела как первый вход).
                let mut known = false;
                let mut store_failure: Option<String> = None;
                match history.lock() {
                    Ok(h) => match h.get_tls_pin(&jid_domain) {
                        Ok(pin) => known = pin.is_some(),
                        Err(e) => store_failure = Some(e.to_string()),
                    },
                    Err(_) => store_failure = Some("history lock poisoned".to_owned()),
                }

                if let Some(reason) = store_failure {
                    let failure = crate::tofu::TofuFailure::StoreUnavailable {
                        host: jid_domain.clone(),
                        stage: "read",
                        reason,
                    };
                    tracing::error!("{failure}");
                    let _ = event_tx.send(XmppEvent::Error(failure.to_string()));
                    true // пин-стор недоступен — не подключаемся наугад
                } else if known {
                    false // уже есть pin — не спрашиваем
                } else {
                    match crate::tofu::tofu_probe_fingerprint(
                        dns.clone(),
                        connect_jid.domain().as_str(),
                        "jabber:client",
                        Default::default(),
                    )
                    .await
                    {
                        Ok(fp) => {
                            let _ = event_tx.send(XmppEvent::TofuChallenge {
                                host: jid_domain.clone(),
                                fingerprint: fp,
                            });

                            // Ждём ответ от пользователя (60s таймаут).
                            let timeout = tokio::time::sleep(std::time::Duration::from_secs(60));
                            tokio::pin!(timeout);
                            let mut user_accepted = None;

                            loop {
                                tokio::select! {
                                    cmd = cmd_rx.recv() => {
                                        match cmd {
                                            Some(XmppCommand::TofuResponse { host: _, accept }) => {
                                                user_accepted = Some(accept);
                                                break;
                                            }
                                            _ => continue,
                                        }
                                    }
                                    _ = &mut timeout => {
                                        tracing::info!("TOFU: confirmation timeout for {jid_domain}");
                                        break;
                                    }
                                }
                            }

                            match user_accepted {
                                Some(true) => false, // OK — proceed
                                Some(false) => {
                                    tracing::info!("TOFU: user rejected certificate for {jid_domain}");
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Connection rejected: user declined TLS certificate for {jid_domain}"),
                                    ));
                                    true // cancelled
                                }
                                None => {
                                    tracing::info!("TOFU: no response, skipping connection for {jid_domain}");
                                    true // cancelled (timeout)
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!("TOFU probe failed for {jid_domain}: {e}");
                            let _ = event_tx.send(XmppEvent::Error(format!(
                                "TOFU probe failed for {jid_domain}: {e}",
                            )));
                            true // cancelled (probe error)
                        }
                    }
                }
            }
        };

        if tofu_cancelled {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            continue;
        }

        // Собираем клиента (TOFU-верификатор сохранит pin в рантайме,
        // если пользователь уже подтвердил и pin ещё не в БД).
        let mut client = build_client(dns, account, connect_jid.clone(), password, history.clone());

        // Полным JID с ресурсом: иначе по логу не проверить, подхватился ли
        // `account.resource` — а в <bind/> уходит именно он.
        tracing::info!("Connecting as {}", connect_jid);

        // Таймер keepalive ping
        let mut ping_interval = tokio::time::interval(PING_INTERVAL);
        // Сброс первого тика: не пинговать сразу после коннекта
        ping_interval.reset();
        // Дозор живости на эту попытку: `PingWatch` не держит своих часов, а
        // `tokio_xmpp::Client` часов не даёт вовсе, поэтому отсчёт — от
        // коннекта: `Instant` заводится здесь и живёт ровно столько, сколько
        // попытка. Промежуток между попытками в бюджет входить не должен:
        // пинг, отправленный за секунду до обрыва, после реконнекта уже не тот
        // транспорт, и отсчитывать его старым временем — значит объявить
        // мёртвым свежее соединение.
        let ping_epoch = std::time::Instant::now();
        let mut ping_watch = util::PingWatch::new(
            PING_RESPONSE_TIMEOUT.as_millis() as u64,
            PING_MAX_UNANSWERED,
        );

        // Цикл событий: XMPP-события + команды из TUI
        // Текущее настроение (XEP-0107), сохраняем между командами внутри соединения
        let mut current_mood: Option<(MoodVariant, Option<String>)> = {
            // Пробуем восстановить из сохранённого состояния
            initial_mood_name.as_ref().and_then(|name| {
                let xml = format!("<{name} xmlns='{}'/>", ns::MOOD);
                let elem = xml.parse::<minidom::Element>().ok()?;
                let variant = MoodVariant::try_from(elem).ok()?;
                Some((variant, initial_mood_text.map(str::to_owned)))
            })
        };
        // Текущий статус (presence show + status text)
        let mut current_show: PresenceShow = match initial_show {
            Some("away") => PresenceShow::Away,
            Some("dnd") => PresenceShow::Dnd,
            Some("xa") => PresenceShow::Xa,
            _ => PresenceShow::Chat,
        };
        let mut current_status: String = initial_status.unwrap_or_default().to_owned();
        // Флаг: хоть раз успешно подключились в этой итерации reconnect-цикла
        let mut ever_been_online = false;
        // Комнаты, в которые входили в этой сессии. Запасной опознователь
        // MUC-присутствия на случай сервера, который не приложил `muc#user`.
        let mut joined_rooms: HashSet<BareJid> = HashSet::new();
        // Bare-адреса контактов, на присутствие которых мы подписаны (сами
        // послали `subscribe` или сервер подтвердил `subscribed`). Держит
        // implicit-подписку от превращения каждого входящего чата в новый
        // `subscribe`; переживает реконнект — подписка живёт на сервере.
        let mut presence_wanted: HashSet<String> = HashSet::new();
        // Состояние ника в каждой комнате: стоим ли в ней и сколько автоповторов
        // уже отправлено (XEP-0045 §7.6). Живёт вместе с `joined_rooms` — это
        // состояние одной сессии воркера.
        let mut nick_states: std::collections::HashMap<BareJid, NickState> =
            std::collections::HashMap::new();
        // Сопоставление MAM-запроса (IQ id) → целевой JID, чтобы в финише
        // знать, для кого запрашивалась история.
        let mut mam_targets: std::collections::HashMap<String, Jid> = std::collections::HashMap::new();
        // Живые MAM-обходы, которые ведёт само соединение (П.20): ключ — bare
        // JID, значение — адресат запроса и план обхода. План сюда приезжает
        // клонированным из движка пакетом `StartMamWalk`; движок считает тот же
        // ход в тени (ему нужны сегмент, исход и строки прогресса), а GUI-петля
        // по живому ключу не дублирует продолжения — их пошлёт вот этот цикл,
        // не просыпаясь.
        let mut mam_walks: std::collections::HashMap<String, (Jid, crate::mam::MamWalker)> =
            std::collections::HashMap::new();
        // Движок PEP-букмарков (XEP-0402).
        let mut bookmark_engine = crate::xep_0402::BookmarkEngine::new();
        // Состояние файлообмена (HTTP Upload / IBB).
        let mut ft_state = xep_0363::FtState::new();
        ft_state.upload_service = account.upload.service.clone();
        // HTTPS PUT проверяет сертификат по тем же пинам, что и соединение,
        // но доверяет им как основанию, а не как надстройке — иначе аплоад
        // на собственный CA падал бы, требуя ещё и системного хранилища.
        ft_state.upload_tls_pins = account.network.tls_pins.clone();

        'connection: loop {
            tokio::select! {
                event = client.next() => {
                    match event {
                        Some(event) => {
                            let is_online = event.is_online();
                            let was_resumed = matches!(&event,
                                tokio_xmpp::Event::Online { resumed: true, .. }
                            );
                            // Ответ на наш пинг снимаем здесь, до разбора:
                            // судьбу соединения не должен решать `handle_event`,
                            // который про `urn:xmpp:ping` ничего не знает и
                            // обязан остаться чистым разбором станз.
                            let ping_reply = ping_reply_id(&event);

                            if !handle_event(event, &mut client, event_tx, history, &account.jid, account.nick.as_deref(), &account.mam, &account.bookmarks, &mut ox_state, &mut joined_rooms, &mut presence_wanted, &mut nick_states, &mut mam_targets, &mut mam_walks, &bare_jid, &mut bookmark_engine, &mut ft_state, &cmd_tx, &account.upload).await {
                                // Отключены — выходим из connection loop для reconnect
                                if is_online && was_resumed {
                                    tracing::info!("SM resume failed, reconnecting fresh");
                                }
                                break 'connection;
                            }

                            // Разобралось успешно — значит транспорт живой:
                            // снимаем отметку и обнуляем полосу промахов.
                            if let Some(id) = ping_reply {
                                ping_watch.on_response(&id);
                            }

                            // После успешного Event::Online — сброс backoff и авто-публикация OX
                            if is_online {
                                ever_been_online = true;

                                // Пересылаем presence с актуальным show/status
                                // (handle_event отправил базовый, тут — полный).
                                let mut pres = Presence::new(PresenceType::None);
                                pres.show = Some(current_show.clone());
                                if !current_status.is_empty() {
                                    use std::collections::BTreeMap;
                                    pres.statuses = BTreeMap::from([(
                                        xmpp_parsers::message::Lang::default(),
                                        current_status.clone(),
                                    )]);
                                }
                                if let Err(e) = client.send_stanza(pres.into()).await {
                                    tracing::error!("Failed to send initial presence: {e}");
                                }

                                if account.openpgp.auto_publish {
                                    if let Some(ref mgr) = ox_state.manager {
                                        publish_ox_key(&mut client, mgr).await;
                                    }
                                }
                                // Авто-discovery HTTP Upload сервиса при каждом Online
                                // (включая SM resume — ft_state свежий, сервис мог измениться).
                                if account.upload.enabled {
                                    discover_upload_service(
                                        &mut client,
                                        account,
                                        &mut ft_state,
                                        event_tx,
                                    ).await;
                                }
                            }
                        }
                        None => {
                            tracing::info!("XMPP stream ended");
                            let _ = event_tx.send(XmppEvent::Disconnected(
                                "Stream ended".into()
                            ));
                            break 'connection;
                        }
                    }
                }
                _ = ping_interval.tick() => {
                    // Keepalive ping (XEP-0199) + дозор живости. Разметка
                    // времени — от начала тика, а не от момента после
                    // `.await`: бюджет тогда не раздувается латентностью
                    // записи в сокет.
                    let now_ms = ping_epoch.elapsed().as_millis() as u64;
                    match ping_watch.on_tick(now_ms) {
                        // Ответ ещё в бюджете — второго пробника не нужно.
                        util::PingAction::Wait => {}
                        util::PingAction::Send => {
                            let ping_payload = minidom::Element::builder("ping", "urn:xmpp:ping")
                                .build();
                            let ping_ns = PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let ping_id = format!("ping-{ping_ns}");
                            let header = xmpp_parsers::iq::IqHeader {
                                from: None,
                                to: None,
                                id: ping_id.clone(),
                            };
                            let ping_iq = xmpp_parsers::iq::Iq::assemble(
                                header,
                                xmpp_parsers::iq::IqPayload::Get(ping_payload),
                            );
                            // Отметку ставим до отправки, тем же `now_ms`: если
                            // `.await` на записи зависнет навсегда, дозор по
                            // тишине (`Timeouts`) подхватит соединение сам, а
                            // ложного «мы спросили» отсюда не приходит.
                            ping_watch.on_sent(ping_id, now_ms);
                            if let Err(e) = client.send_stanza(ping_iq.into()).await {
                                tracing::warn!("Keepalive ping failed: {e}");
                                break 'connection;
                            }
                        }
                        util::PingAction::Dead { unanswered, silent_for_ms } => {
                            // Собственно дефект: в мёртвый на ACK сокет запись
                            // не возвращает ошибку никогда, так что ловить её
                            // здесь нечем. Молчание — единственный сигнал, и
                            // приходит он из проверки ответа, а не из сокета.
                            let secs = silent_for_ms / 1000;
                            tracing::warn!(
                                "ping unanswered {unanswered}× ({secs}s) — соединение объявлено мёртвым"
                            );
                            let _ = event_tx.send(XmppEvent::Disconnected(format!(
                                "нет ответа на пинг ({unanswered}× подряд, {secs} с)"
                            )));
                            break 'connection;
                        }
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(XmppCommand::SendMessage { to, body, groupchat, id }) => {
                            // Ключа собеседника нет, а режим шифрования не
                            // «off» — спросим PEP прямо сейчас (XEP-0373 §4):
                            // ответ приедет асинхронно и следующее сообщение
                            // уйдёт уже шифрованным. Для `auto` это шанс, для
                            // `always` — перспектива отказа «ключа нет». В
                            // полёте/выключено — хелпер сам решит молчать.
                            if !groupchat
                                && ox_state.effective_encrypt(&to.to_bare()) != OxEncryptMode::Off
                            {
                                let contact = to.to_bare();
                                if !ox_state.key_cache.contains_key(&contact)
                                    && !ox_state.key_pending.contains(&contact)
                                {
                                    // Автозапрос скромен в словах: человек
                                    // уже получит «🔓 ушло открытым» (auto)
                                    // или «🔒 НЕ отправлено» (always), а
                                    // вторая строка с той же причиной на
                                    // каждое сообщение — шум.
                                    match begin_ox_fetch(&mut client, &mut ox_state, &to).await {
                                        OxFetchStart::Started => {
                                            tracing::debug!("OX: автозапрос ключей {contact} отправлен")
                                        }
                                        other => tracing::debug!(
                                            "OX: автозапрос ключей {contact} не состоялся: {other:?}"
                                        ),
                                    }
                                }
                            }
                            match send_message(&mut client, &to, &body, &current_mood, &ox_state, groupchat, id).await {
                                Err(reason) => {
                                    // Политика не пустила станцию в сеть. В
                                    // историю — ничего: записать то, чего не
                                    // было, значит соврать архиву.
                                    let _ = event_tx.send(XmppEvent::OxEncryptRefused {
                                        jid: to.clone(),
                                        reason,
                                    });
                                }
                                Ok((id, plan)) => {
                                    // В историю — с `@id` ушедшей станции: по
                                    // нему carbon-копия и архивная копия того
                                    // же сообщения не заведут вторую строку.
                                    // Сюда всегда летит ОРИГИНАЛЬНЫЙ текст, а
                                    // не заглушка из `<body/>`: лента и поиск
                                    // читаются человеком, а не собеседником.
                                    let ids = id.map(|v| vec![(v, IdKind::Origin)]).unwrap_or_default();
                                    store_message(
                                        history,
                                        &account.jid,
                                        &to.to_bare().to_string(),
                                        &body,
                                        Direction::Outgoing,
                                        None,
                                        &ids,
                                        // Автора не указываем: адрес с ресурсом нам
                                        // здесь неизвестен — `@id` станции рисует
                                        // сервер, а наш `jid_local` уже лежит в строке.
                                        &Author::UNKNOWN,
                                    );
                                    if plan == OxSendPlan::Plaintext {
                                        // Ключа нет, текст ушёл. Повторы
                                        // отсекает TUI — ровно раз на контакт.
                                        let _ = event_tx.send(XmppEvent::OxEncryptUnencrypted {
                                            jid: to.to_bare().into(),
                                        });
                                    }
                                }
                            }
                        }
                        Some(XmppCommand::SendStanza(stanza)) => {
                            if let Err(e) = client.send_stanza(stanza).await {
                                tracing::error!("send_stanza failed: {e}");
                            }
                        }
                        Some(XmppCommand::SendChatState { to, state, groupchat }) => {
                            send_chat_state(&mut client, &to, &state, groupchat).await;
                        }
                        Some(XmppCommand::SetTopic { room, topic }) => {
                            send_room_topic(&mut client, &room, &topic).await;
                        }
                        Some(XmppCommand::RequestMam { to, max, start, end, groupchat, no_with_filter, rsm_before, rsm_after }) => {
                            let _ = send_mam_page(
                                &mut client, &mut mam_targets, &bare_jid, &to,
                                max, start, end, groupchat, no_with_filter,
                                rsm_before.as_deref(), rsm_after.as_deref(),
                            ).await;
                        }
                        Some(XmppCommand::StartMamWalk { to, walker, first }) => {
                            // Соединение берёт обход на себя (П.20): ключ —
                            // bare JID, им же движок снимет автомат, если
                            // решит кончить раньше плана. Первая станция — тот
                            // же `RequestMam`, что ушёл бы и без обхода;
                            // автомат заводим только если он ушёл, иначе в
                            // реестре висел бы обход, чей `<fin/>` не приедет
                            // никогда.
                            let key = to.to_bare().to_string();
                            let sent = match *first {
                                XmppCommand::RequestMam {
                                    max, start, end, groupchat, no_with_filter,
                                    ref rsm_before, ref rsm_after, ..
                                } => send_mam_page(
                                    &mut client, &mut mam_targets, &bare_jid, &to,
                                    max, start, end, groupchat, no_with_filter,
                                    rsm_before.as_deref(), rsm_after.as_deref(),
                                ).await,
                                _ => {
                                    tracing::warn!(
                                        "MAM walk {key}: первая станция — не RequestMam, обход не заведён"
                                    );
                                    false
                                }
                            };
                            if sent {
                                tracing::info!("MAM walk {key}: обход ведёт соединение");
                                mam_walks.insert(key, (to.clone(), *walker));
                            } else {
                                let _ = event_tx.send(XmppEvent::MamError {
                                    target: Some(to),
                                    reason: "запрос архива не ушёл на провод".to_string(),
                                });
                            }
                        }
                        Some(XmppCommand::CancelMamWalk { jid }) => {
                            if mam_walks.remove(&jid).is_some() {
                                tracing::info!("MAM walk {jid}: обход снят движком");
                            }
                        }
                        Some(XmppCommand::SetMood { mood, text }) => {
                            if let Some(m) = &mood {
                                // Парсим строку через XML-элемент (единственный способ для MoodEnum)
                                let xml = format!("<{m} xmlns='{}'/>", ns::MOOD);
                                match xml.parse::<minidom::Element>() {
                                    Ok(elem) => match MoodVariant::try_from(elem) {
                                        Ok(variant) => {
                                            current_mood = Some((variant, text));
                                            tracing::info!("Mood set to {m}");
                                        }
                                        Err(e) => {
                                            let msg = format!("Unknown mood '{m}': {e}");
                                            let _ = event_tx.send(XmppEvent::Error(msg));
                                        }
                                    },
                                    Err(e) => {
                                        let msg = format!("Invalid mood name '{m}': {e}");
                                        let _ = event_tx.send(XmppEvent::Error(msg));
                                    }
                                }
                            } else {
                                current_mood = None;
                                tracing::info!("Mood cleared");
                            }
                        }
                        Some(XmppCommand::SetStatus { show, status }) => {
                            if let Some(s) = &show {
                                match s.as_str() {
                                    "away" => current_show = PresenceShow::Away,
                                    "dnd" => current_show = PresenceShow::Dnd,
                                    "xa" => current_show = PresenceShow::Xa,
                                    "chat" => current_show = PresenceShow::Chat,
                                    invalid => {
                                        let msg = format!("Unknown show '{invalid}'; valid: chat, away, dnd, xa");
                                        let _ = event_tx.send(XmppEvent::Error(msg));
                                    }
                                }
                            }
                            if let Some(s) = &status {
                                current_status = s.clone();
                            }
                            // Отправляем обновлённый presence
                            let mut pres = Presence::new(PresenceType::None);
                            pres.show = Some(current_show.clone());
                            if !current_status.is_empty() {
                                use std::collections::BTreeMap;
                                pres.statuses = BTreeMap::from([(
                                    xmpp_parsers::message::Lang::default(),
                                    current_status.clone(),
                                )]);
                            }
                            if let Err(e) = client.send_stanza(pres.into()).await {
                                tracing::error!("Failed to send presence update: {e}");
                            }
                            tracing::info!("Status set to show={:?}, status={:?}", current_show, current_status);
                        }
                        Some(XmppCommand::JoinRoom { room, nick }) => {
                            // MUC join: presence + muc#user
                            let nick = resolve_muc_nick(
                                nick.as_deref(),
                                bookmark_engine.nick_for(&room),
                                account.nick.as_deref(),
                                jid_localpart(&account.jid),
                            );
                            let full_jid = format!("{room}/{nick}");
                            match Jid::from_str(&full_jid) {
                                Ok(to) => {
                                    let bare = to.to_bare();
                                    let pres = muc_join_presence(to);
                                    if let Err(e) = client.send_stanza(pres.into()).await {
                                        tracing::error!("MUC join failed: {e}");
                                        let _ = event_tx.send(XmppEvent::Error(
                                            format!("Cannot join '{room}': {e}")
                                        ));
                                    } else {
                                        // Участие фиксируется только после
                                        // отправки: вставленное до неё членство
                                        // в комнате оставалось бы в
                                        // `joined_rooms` и после неудачи —
                                        // фантом, на который маршрутизатор
                                        // ждёт groupchat-трафик.
                                        joined_rooms.insert(bare.clone());
                                        // Явный `/join` — новое намерение:
                                        // лестница попыток прошлой попытки
                                        // человеку только помешает.
                                        nick_states.remove(&bare);
                                        tracing::info!("Joined MUC {room} as {nick}");
                                    }
                                }
                                // Молча выбросить команду нельзя: у `/join` нет
                                // другого канала ответа, а TUI и управляющий
                                // сокет уже отчитались перед человеком.
                                Err(e) => {
                                    tracing::error!("MUC join rejected '{full_jid}': {e}");
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Cannot join '{room}' as '{nick}': {e}")
                                    ));
                                }
                            }
                        }
                        Some(XmppCommand::ChangeNick { room, nick }) => {
                            // Никакой optimistic-публикации RoomNick: каким
                            // именем мы стоим в комнате, решает эхо сервера
                            // (код 110). До него `room_nicks` хранит прежнее
                            // имя, и подсветка упоминаний не врёт о нике,
                            // который нам ещё не выдали (или не выдаст — 409).
                            let full_jid = format!("{room}/{nick}");
                            match Jid::from_str(&full_jid) {
                                Ok(to) => {
                                    let pres = nick_change_presence(to);
                                    if let Err(e) = client.send_stanza(pres.into()).await {
                                        tracing::error!("MUC nick change failed: {e}");
                                        let _ = event_tx.send(XmppEvent::Error(
                                            format!("Cannot change nick in '{room}': {e}")
                                        ));
                                    } else {
                                        tracing::info!("Nick change requested in {room}: {nick}");
                                    }
                                }
                                Err(e) => {
                                    tracing::error!("MUC nick change rejected '{full_jid}': {e}");
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Cannot change nick in '{room}' to '{nick}': {e}")
                                    ));
                                }
                            }
                        }
                        Some(XmppCommand::LeaveRoom { room }) => {
                            // MUC leave: unavailable presence
                            match Jid::from_str(&room) {
                                Ok(to) => {
                                    joined_rooms.remove(&to.to_bare());
                                    // Мы из комнаты вышли — и попытки сменить
                                    // ник в ней больше не идут ни до чего.
                                    nick_states.remove(&to.to_bare());
                                    // Ник больше не наш: без этого события
                                    // приложение помнило бы его до выхода и в
                                    // режиме `mentions` молчало бы о чужих
                                    // разговорах под нашим именем.
                                    let _ = event_tx.send(XmppEvent::RoomNick {
                                        room: to.to_bare().to_string(),
                                        nick: String::new(),
                                    });
                                    let mut pres = Presence::new(PresenceType::Unavailable);
                                    pres.to = Some(to);
                                    if let Err(e) = client.send_stanza(pres.into()).await {
                                        tracing::error!("MUC leave failed: {e}");
                                    } else {
                                        tracing::info!("Left MUC {room}");
                                    }
                                }
                                Err(e) => {
                                    tracing::error!("MUC leave rejected '{room}': {e}");
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Cannot leave '{room}': {e}")
                                    ));
                                }
                            }
                        }
                        Some(XmppCommand::Search { query }) => {
                            let items = search_items(history, &query);
                            let _ = event_tx.send(XmppEvent::SearchResult {
                                query: Some(query),
                                items,
                                lines: vec![],
                            });
                        }
                        Some(XmppCommand::RosterRemove { jid }) => {
                            // RFC 6121 §2.5: Удаление контакта из ростера.
                            let iq_id = format!("roster-remove-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                            let query_xml = format!(
                                r#"<query xmlns='jabber:iq:roster'>
    <item jid='{jid}' subscription='remove'/>
  </query>"#,
                                jid = jid.to_bare(),
                            );
                            match query_xml.parse::<minidom::Element>() {
                                Ok(query_el) => {
                                    let header = IqHeader { from: None, to: None, id: iq_id };
                                    let iq = Iq::assemble(header, IqPayload::Set(query_el));
                                    if let Err(e) = client.send_stanza(iq.into()).await {
                                        tracing::error!("Roster remove send failed: {e}");
                                    } else {
                                        tracing::info!("Roster remove sent for {jid}");
                                        let _ = event_tx.send(XmppEvent::RosterRemove { jid: jid.to_string() });
                                    }
                                }
                                Err(e) => tracing::error!("Roster remove XML parse error: {e}"),
                            }
                        }
                        Some(XmppCommand::RosterSet { jid, name, groups, subscribe }) => {
                            // RFC 6121 §2.3.1: `set` заменяет запись целиком,
                            // поэтому имя и группы caller обязан передать теми,
                            // что у записи есть сейчас, — молча пропущенное
                            // поле сервер трактует как «стёрто».
                            let iq_id = format!("roster-set-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                            let esc = |s: &str| {
                                s.replace('&', "&amp;")
                                    .replace('<', "&lt;")
                                    .replace('>', "&gt;")
                                    .replace('\'', "&apos;")
                                    .replace('"', "&quot;")
                            };
                            let mut item = format!("<item jid='{}'", esc(&jid));
                            if let Some(n) = &name {
                                item.push_str(&format!(" name='{}'", esc(n)));
                            }
                            if subscribe {
                                item.push_str(" ask='subscribe'");
                            }
                            if groups.is_empty() {
                                item.push_str("/>");
                            } else {
                                item.push('>');
                                for g in &groups {
                                    item.push_str(&format!("<group>{}</group>", esc(g)));
                                }
                                item.push_str("</item>");
                            }
                            let query_xml =
                                format!(r#"<query xmlns='jabber:iq:roster'>{item}</query>"#);
                            match query_xml.parse::<minidom::Element>() {
                                Ok(query_el) => {
                                    let header = IqHeader { from: None, to: None, id: iq_id };
                                    let iq = Iq::assemble(header, IqPayload::Set(query_el));
                                    if let Err(e) = client.send_stanza(iq.into()).await {
                                        tracing::error!("Roster set send failed: {e}");
                                        let _ = event_tx.send(XmppEvent::Error(
                                            format!("Roster update for '{jid}' failed: {e}")
                                        ));
                                    } else {
                                        tracing::info!("Roster set sent for {jid}");
                                    }
                                }
                                Err(e) => tracing::error!("Roster set XML parse error: {e}"),
                            }
                        }
                        Some(XmppCommand::SetStanzaLog { on }) => {
                            set_stanza_logging(on);
                        }
                        Some(XmppCommand::TofuResponse { .. }) => {
                            // TOFU confirmation is handled at the reconnect
                            // level, not inside a live connection.
                        }
                        Some(XmppCommand::PublishBookmark { room, name, nick, password, autojoin }) => {
                            let room_jid = match BareJid::new(&room) {
                                Ok(j) => j,
                                Err(_) => {
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Invalid room JID: '{room}'")
                                    ));
                                    continue;
                                }
                            };
                            let bm = crate::xep_0402::Bookmark {
                                room: room_jid,
                                name,
                                nick,
                                password,
                                autojoin,
                            };
                            if let Some(cmd) = bookmark_engine.build_publish_iq(bare_jid.as_str(), &bm) {
                                if let XmppCommand::SendStanza(stanza) = cmd {
                                    if let Err(e) = client.send_stanza(stanza).await {
                                        tracing::error!("Bookmark publish failed: {e}");
                                    }
                                }
                            }
                            // Локально обновляем кэш
                            bookmark_engine.handle_items(vec![
                                xmpp_parsers::pubsub::pubsub::Item {
                                    id: Some(xmpp_parsers::pubsub::ItemId(room)),
                                    publisher: None,
                                    payload: Some(bm.to_conference_element()),
                                }
                            ]);
                            let items = bookmark_engine.all().into_iter().cloned().collect();
                            let _ = event_tx.send(XmppEvent::BookmarksUpdated { items });
                        }
                        Some(XmppCommand::RetractBookmark { room }) => {
                            let room_jid = match BareJid::new(&room) {
                                Ok(j) => j,
                                Err(_) => {
                                    let _ = event_tx.send(XmppEvent::Error(
                                        format!("Invalid room JID: '{room}'")
                                    ));
                                    continue;
                                }
                            };
                            if let Some(cmd) = bookmark_engine.build_retract_iq(bare_jid.as_str(), &room_jid) {
                                if let XmppCommand::SendStanza(stanza) = cmd {
                                    if let Err(e) = client.send_stanza(stanza).await {
                                        tracing::error!("Bookmark retract failed: {e}");
                                    }
                                }
                            }
                            // Локально удаляем из кэша
                            bookmark_engine.handle_retract(vec![xmpp_parsers::pubsub::ItemId(room)]);
                            let items = bookmark_engine.all().into_iter().cloned().collect();
                            let _ = event_tx.send(XmppEvent::BookmarksUpdated { items });
                        }
                        Some(XmppCommand::RequestBookmarks) => {
                            if let Some(cmd) = bookmark_engine.build_request_iq(bare_jid.as_str()) {
                                if let XmppCommand::SendStanza(stanza) = cmd {
                                    if let Err(e) = client.send_stanza(stanza).await {
                                        tracing::warn!("Bookmark request failed: {e}");
                                    }
                                }
                            }
                        }
                        Some(XmppCommand::S5bProxy(value)) => {
                            if value.is_empty() {
                                let _ = event_tx.send(XmppEvent::FileTransfer(
                                    FtEvent::StatusReport {
                                        pending_slots: ft_state.pending_slots.len(),
                                        ibb_sessions: ft_state.ibb_sessions.keys().cloned().collect(),
                                        upload_service: ft_state.upload_service.clone(),
                                        max_file_size: ft_state.max_file_size,
                                        s5b_proxy: s5b_proxy_label(&ft_state),
                                    },
                                ));
                            } else if value.eq_ignore_ascii_case("auto") {
                                ft_state.s5b_override = None;
                                ft_state.s5b_proxy = None;
                                ft_state.s5b_discovery_in_flight = false;
                                s5b_discover(&mut client, &mut ft_state, &account.jid).await;
                            } else {
                                match value.parse::<Jid>() {
                                    Ok(jid) => {
                                        ft_state.s5b_override = Some(jid.to_string());
                                        ft_state.s5b_proxy = None;
                                        ft_state.s5b_discovery_in_flight = true;
                                        let aid = ft_state.next_s5b_probe_id("addr");
                                        ft_state.s5b_addr_probes.insert(aid.clone(), jid.clone());
                                        if let Err(e) = send_disco_get(
                                            &mut client,
                                            jid,
                                            aid.clone(),
                                            crate::xep_0065::NS_BYTESTREAMS,
                                        )
                                        .await
                                        {
                                            ft_state.s5b_addr_probes.remove(&aid);
                                            ft_state.s5b_discovery_in_flight = false;
                                            let _ = event_tx.send(XmppEvent::FileTransfer(
                                                FtEvent::S5bProxyNotFound {
                                                    error: format!("cannot ask the proxy for its address: {e}"),
                                                },
                                            ));
                                        }
                                    }
                                    Err(e) => tracing::warn!("ignoring invalid SOCKS5 proxy '{value}': {e}"),
                                }
                            }
                        }
                        Some(XmppCommand::FileTransfer(cmd)) => {
                            handle_ft_command(
                                cmd, &mut client, event_tx, cmd_tx, &mut ft_state,
                                &account.upload, history, &account.jid,
                            ).await;
                        }
                        Some(XmppCommand::Disconnect) | None => {
                            client.send_end().await?;
                            let _ = event_tx.send(XmppEvent::Disconnected(
                                "Shutting down".into()
                            ));
                            return Ok(());
                        }
                        Some(XmppCommand::ImportOxKey { to, armored }) => {
                            if !ox_state.enabled {
                                let _ = event_tx.send(XmppEvent::OxKeyImported {
                                    jid: to,
                                    fingerprint: String::new(),
                                    detail: "OpenPGP выключён для этого аккаунта".to_string(),
                                });
                            } else {
                                remember_ox_key(&to, "", &armored, &mut ox_state, &event_tx);
                                match crate::xep_0373::fingerprint_of_armored(&armored) {
                                    Ok(fpr) => {
                                        let _ = event_tx.send(XmppEvent::OxKeyImported {
                                            jid: to,
                                            fingerprint: fpr,
                                            detail: String::new(),
                                        });
                                    }
                                    Err(e) => {
                                        let _ = event_tx.send(XmppEvent::OxKeyImported {
                                            jid: to,
                                            fingerprint: String::new(),
                                            detail: format!("ключ не читается: {e}"),
                                        });
                                    }
                                }
                            }
                        }
                        Some(XmppCommand::ImportOxSecretKey { bytes, force }) => {
                            let me = Jid::from(bare_jid.clone());
                            // Менеджер лениво: с выключенным OX его обычно нет,
                            // а восстановить ключ человек хочет как раз чтобы
                            // потом всё включить. Каталог аккаунта — то же
                            // место, где ключ лежал бы всегда.
                            if ox_state.manager.is_none() {
                                ox_state.manager =
                                    match crate::xep_0373::OxManager::open_for(&account.jid) {
                                        Ok(mgr) => Some(mgr),
                                        Err(e) => {
                                            tracing::warn!("OX: хранилище ключей не открылось: {e}");
                                            None
                                        }
                                    };
                            }
                            match ox_state.manager.as_mut() {
                                None => {
                                    let _ = event_tx.send(XmppEvent::OxKeyImported {
                                        jid: me,
                                        fingerprint: String::new(),
                                        detail: "хранилище ключей не открылось \
                                                 (проверьте XDG_CONFIG_HOME)"
                                            .to_string(),
                                    });
                                }
                                Some(mgr) => match mgr.import_secret_key(&bytes, force) {
                                    Ok(fpr) => {
                                        let _ = event_tx.send(XmppEvent::OxKeyImported {
                                            jid: me,
                                            fingerprint: fpr,
                                            detail: String::new(),
                                        });
                                    }
                                    Err(e) => {
                                        let _ = event_tx.send(XmppEvent::OxKeyImported {
                                            jid: me,
                                            fingerprint: String::new(),
                                            detail: e.to_string(),
                                        });
                                    }
                                },
                            }
                        }
                        Some(XmppCommand::TrustOxKey(bare)) => {
                            let jid = Jid::from(bare.clone());
                            match ox_state.trust_key(&bare) {
                                Ok(Some(fpr)) => {
                                    let _ = event_tx.send(XmppEvent::OxKeyTrusted {
                                        jid,
                                        confirmed: Some(fpr),
                                    });
                                }
                                Ok(None) => {
                                    let _ = event_tx.send(XmppEvent::OxKeyTrusted {
                                        jid,
                                        confirmed: None,
                                    });
                                }
                                Err(e) => {
                                    let _ = event_tx.send(XmppEvent::Error(format!(
                                        "не удалось подтвердить ключ {bare}: {e}"
                                    )));
                                }
                            }
                        }
                        Some(XmppCommand::ForgetOxKey(bare)) => {
                            let jid = Jid::from(bare.clone());
                            match ox_state.forget_key(&bare) {
                                Ok(had) => {
                                    let _ = event_tx.send(XmppEvent::OxKeyForgotten {
                                        jid,
                                        removed: usize::from(had),
                                    });
                                }
                                Err(e) => {
                                    let _ = event_tx.send(XmppEvent::Error(format!(
                                        "не удалось забыть ключ {bare}: {e}"
                                    )));
                                }
                            }
                        }
                        Some(XmppCommand::ListOxKeys) => {
                            let mut contacts: Vec<crate::xmpp::ox::OxContact> = ox_state
                                .keystore
                                .as_ref()
                                .map(|s| s.contacts().map(|(_, c)| c.clone()).collect())
                                .unwrap_or_default();
                            contacts.sort_by(|a, b| a.jid.cmp(&b.jid));
                            let _ = event_tx.send(XmppEvent::OxKeyStoreStatus {
                                available: ox_state.keystore.is_some(),
                                contacts,
                            });
                        }
                        Some(XmppCommand::SetOxEncrypt(mode)) => {
                            ox_state.set_encrypt(mode);
                            let _ = event_tx.send(XmppEvent::OxEncryptSet {
                                contact: None,
                                mode: ox_mode_label(mode).to_string(),
                            });
                        }
                        Some(XmppCommand::SetOxContactEncrypt { bare, mode }) => {
                            let had = ox_state.set_contact_encrypt(&bare, mode);
                            let _ = event_tx.send(XmppEvent::OxEncryptSet {
                                contact: Some(Jid::from(bare)),
                                mode: match mode {
                                    Some(m) => ox_mode_label(m).to_string(),
                                    None => {
                                        if had { "reset".to_string() } else { "nothing".to_string() }
                                    }
                                },
                            });
                        }
                        Some(XmppCommand::RepublishOxKey(bare)) => {
                            let jid = Jid::from(bare.clone());
                            let detail = match ox_state
                                .keystore
                                .as_ref()
                                .and_then(|s| s.contact(&bare))
                                .map(|c| c.fingerprint.clone())
                            {
                                None => Some("контакт не найден в хранилище".to_string()),
                                Some(fpr) => match ox_state
                                    .keystore
                                    .as_ref()
                                    .map(|s| (fpr.clone(), s))
                                    .and_then(|(fpr, s)| s.read_key(&fpr).ok().map(|a| (fpr, a)))
                                {
                                    Some((fpr, armor)) => {
                                        publish_ox_key_into(&mut client, &fpr, &armor).await;
                                        None
                                    }
                                    None => Some("файл ключа не читается".to_string()),
                                },
                            };
                            // Успех здесь молчит: станция ещё не ответила, а
                            // optimistic «опубликовано» вранье равно сильнее
                            // ошибки. Вердикт придёт от сервера событием
                            // OxKeyPublished; сюда — только локальные отказы.
                            if let Some(detail) = detail {
                                let _ = event_tx.send(XmppEvent::OxKeyRepublished {
                                    jid,
                                    ok: false,
                                    detail,
                                });
                            }
                        }
                        Some(XmppCommand::PublishOxKey) => {
                            if let Some(ref mgr) = ox_state.manager {
                                publish_ox_key(&mut client, mgr).await;
                            } else {
                                let _ = event_tx.send(XmppEvent::Error(
                                    "OX not enabled for this account".into()
                                ));
                            }
                        }
                        Some(XmppCommand::FetchOxKeys(to)) => {
                            let detail = match begin_ox_fetch(&mut client, &mut ox_state, &to).await {
                                OxFetchStart::Started => None,
                                OxFetchStart::Already => {
                                    Some("запрос ключей этому контакту уже в полёте".to_string())
                                }
                                OxFetchStart::Disabled => {
                                    Some("OpenPGP выключён или ключ аккаунта не готов".to_string())
                                }
                                OxFetchStart::SendFailed(e) => {
                                    Some(format!("disco#items не ушёл на провод: {e}"))
                                }
                            };
                            if let Some(detail) = detail {
                                let _ = event_tx.send(XmppEvent::OxKeysFetched {
                                    jid: to,
                                    fetched: 0,
                                    detail,
                                });
                            }
                        }
                    }
                }
            }
        }

        // Сброс backoff если мы были онлайн (graceful disconnect),
        // иначе экспоненциальный рост до MAX_RETRY_DELAY
        if ever_been_online {
            retry_delay = std::time::Duration::from_secs(1);
        }
        tracing::info!("Reconnecting in {retry_delay:?}...");
        tokio::time::sleep(retry_delay).await;
        retry_delay = std::cmp::min(retry_delay * 2, MAX_RETRY_DELAY);
    }
}

/// XEP-0373 §3: уведомление PEP о публичном ключе кладёт ключ в кэш проверки
/// подписей и гасит станцию; true — станция была уведомлением.
///
/// Гасить обязанность: `<public-key/>` приезжает без `<body/>`, и без раннего
/// выхода станция доезжала до ветки сообщений, где ей рисовалась пустая строка
/// «<alice@example.org> ». Ключ кэшируется только при включённом OpenPGP: без
/// менеджера проверять нечем, а держать чужие ключи в памяти про запас незачем.
/// При кэшировании шлёт `OxKeyCached` в TUI.
fn cache_pep_key(
    msg: &Message,
    from: &Jid,
    ox_state: &mut OxState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) -> bool {
    let (fpr, armored) = match extract_pep_public_key(msg) {
        Some(found) => found,
        None => return false,
    };
    if ox_state.enabled {
        remember_ox_key(from, &fpr, &armored, ox_state, event_tx);
    }
    true
}

/// Ключ собеседника найден — приезжает ли он пушем (PEP-уведомление) или по
/// нашему запросу (`/ox fetch`, XEP-0373 §4): записать в хранилище с TOFU и
/// доложить в TUI. При подмене старый ключ НЕ двигается — см.
/// `KeyStore::record`; новый ждёт `/ox trust`.
fn remember_ox_key(
    from: &Jid,
    fpr: &str,
    armored: &str,
    ox_state: &mut OxState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) {
    let bare = from.to_bare();
    let jid_s = bare.to_string();
    let outcome = match &mut ox_state.keystore {
        Some(store) => match store.record(&bare, armored, "pep", &mut ox_state.key_cache) {
            Ok(outcome) => Some(outcome),
            Err(e) => {
                // Ключ без дисковой опоры всё ещё годен для проверки этого
                // сообщения, но TOFU здесь не гарантирован — молчать нельзя.
                tracing::warn!("OX: ключ {fpr} не записан в хранилище: {e}");
                ox_state.key_cache.insert(bare.clone(), armored.to_string());
                None
            }
        },
        None => {
            ox_state.key_cache.insert(bare.clone(), armored.to_string());
            None
        }
    };
    match outcome {
        Some(OxKeyOutcome::Changed { old, new }) => {
            // Новый ключ НЕ встал на место старого: контакт в лист
            // ожидания, шифрование остановлено до /ox trust.
            ox_state.key_pending.insert(bare.clone());
            tracing::warn!("OX: отпечаток контакта {bare} сменился: {old} → {new}");
            let _ = event_tx.send(XmppEvent::OxKeyChanged { jid: from.clone(), old, new });
        }
        Some(OxKeyOutcome::Added { fingerprint }) => {
            tracing::debug!("OX: ключ {fingerprint} контакта {bare} в кэше");
            let _ = event_tx.send(XmppEvent::OxKeyCached { jid: jid_s, fingerprint });
        }
        Some(OxKeyOutcome::Same) => {
            tracing::debug!("OX: ключ {fpr} контакта {bare} — уже известен");
        }
        None => {
            tracing::debug!("OX: ключ {fpr} контакта {bare} в кэше (без хранилища)");
            let _ = event_tx.send(XmppEvent::OxKeyCached { jid: jid_s, fingerprint: fpr.to_string() });
        }
    }
}

/// Обработать IQ-ответ на запрос букмарков (XEP-0402). Извлекает элементы
/// из pubsub-ответа, обновляет engine, авто-join комнаты если включено.
async fn handle_bookmark_iq_result(
    engine: &mut crate::xep_0402::BookmarkEngine,
    iq: &xmpp_parsers::iq::Iq,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    autojoin_enabled: bool,
    joined_rooms: &mut HashSet<BareJid>,
    account_nick: Option<&str>,
    local_jid: &str,
) {
    let Iq::Result { payload: Some(payload), .. } = iq else { return };
    let items = match crate::xep_0402::extract_bookmarks_items(payload) {
        Some(items) => items,
        None => return,
    };

    let cmds = engine.handle_items(items);
    let bookmark_list = engine.all().into_iter().cloned().collect();
    let _ = event_tx.send(XmppEvent::BookmarksUpdated { items: bookmark_list });

    // Auto-join комнат с autojoin=true
    if autojoin_enabled {
        for cmd in cmds {
            if let XmppCommand::JoinRoom { room, nick } = cmd {
                let nick = resolve_muc_nick(
                    None,
                    nick.as_deref(),
                    account_nick,
                    jid_localpart(local_jid),
                );
                let full_jid = format!("{room}/{nick}");
                if let Ok(to) = Jid::from_str(&full_jid) {
                    let bare = to.to_bare();
                    let pres = muc_join_presence(to);
                    if let Err(e) = client.send_stanza(pres.into()).await {
                        tracing::warn!("Auto-join bookmark room {room} failed: {e}");
                    } else {
                        joined_rooms.insert(bare.clone());
                        tracing::info!("Auto-joined bookmark room {room} as {nick}");
                    }
                }
            }
        }
    }
}

/// Проверить, является ли входящее сообщение PEP-уведомлением об изменении
/// букмарков (XEP-0402). Если да — обновить engine и авто-join. Никакого
/// `RoomNick` отсюда не уходит: каким ником мы встали, скажет только эхо
/// сервера, а до него утверждать нечего.
async fn handle_bookmark_pep_event(
    msg: &Message,
    engine: &mut crate::xep_0402::BookmarkEngine,
    client: &mut Client,
    bookmarks_config: &crate::config::BookmarksConfig,
    account_nick: Option<&str>,
    local_jid: &str,
) -> bool {
    for payload in &msg.payloads {
        let (items, retracted) = match crate::xep_0402::extract_bookmarks_event(payload) {
            Some(v) => v,
            None => continue,
        };

        if !items.is_empty() {
            let cmds = engine.handle_items(items);
            if bookmarks_config.autojoin {
                for cmd in cmds {
                    if let XmppCommand::JoinRoom { room, nick } = cmd {
                        let nick = resolve_muc_nick(
                            None,
                            nick.as_deref(),
                            account_nick,
                            jid_localpart(local_jid),
                        );
                        let full_jid = format!("{room}/{nick}");
                        if let Ok(to) = Jid::from_str(&full_jid) {
                            let pres = muc_join_presence(to);
                            if let Err(e) = client.send_stanza(pres.into()).await {
                                tracing::warn!("Auto-join (PEP) {room} failed: {e}");
                            } else {
                                tracing::info!("Auto-joined (PEP) {room} as {nick}");
                            }
                        }
                    }
                }
            }
        }
        if !retracted.is_empty() {
            engine.handle_retract(retracted);
        }
        return true;
    }
    false
}

/// `/rawxml`: пишет ли воркер входящие станции в отладочный буфер. Флаг
/// глобальный: `handle_event` живёт в воркере соединения и состояние `App` не
/// видит (и сам упирается в `too_many_arguments`, §2.4 DEVELOPMENT.md), а
/// глобальный переключатель в этом модуле уже есть — `PING_COUNTER`.
static STANZA_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Включить/выключить перехват входящих станций (`/rawxml`).
pub fn set_stanza_logging(on: bool) {
    STANZA_LOG.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Станция обратно в XML — то, что `/rawxml` показывает в журнале.
///
/// `tokio-xmpp` отдаёт уже разобранный `Stanza`, поэтому в журнале — сборка
/// `xso::PrintRawXml` из разобранного, а не дамп байтов сокета: станция
/// печатается целиком и с `xmlns='jabber:client'` (видно в прогоне
/// `research/sim/scenarios/p4-muc-rawxml.txt`, кадр «назад-1»), но что в неё
/// попало решает парсер, а не сокет. Для отладки протокола этого достаточно —
/// важно содержимое станции, — а называть вывод «дампом сокета» было бы
/// неправдой.
///
/// Ответ всегда одна строка: перевод строки внутри текста станции показан как
/// `\n`, иначе одна станция заняла бы несколько строк буфера и сдвинула окно.
fn stanza_to_text(stanza: &Stanza) -> String {
    xso::PrintRawXml(stanza)
        .to_string()
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

/// Обработать событие от tokio-xmpp. Возвращает true, если поток жив.
async fn handle_event(
    event: Event,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    history: &Arc<Mutex<History>>,
    local_jid: &str,
    account_nick: Option<&str>,
    mam_config: &crate::config::MamConfig,
    bookmarks_config: &crate::config::BookmarksConfig,
    ox_state: &mut OxState,
    joined_rooms: &mut HashSet<BareJid>,
    presence_wanted: &mut HashSet<String>,
    nick_states: &mut std::collections::HashMap<BareJid, NickState>,
    mam_targets: &mut std::collections::HashMap<String, Jid>,
    mam_walks: &mut std::collections::HashMap<String, (Jid, crate::mam::MamWalker)>,
    server: &BareJid,
    bookmark_engine: &mut crate::xep_0402::BookmarkEngine,
    ft_state: &mut xep_0363::FtState,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    upload_config: &crate::config::UploadConfig,
) -> bool {
    match event {
        Event::Online { bound_jid, resumed, .. } => {
            let _ = event_tx.send(XmppEvent::Connected {
                jid: bound_jid.to_string(),
            });
            // DST.ADDR инициатора считается от полного related-local-JID
            // (XEP-0065 §6.7); offer же уезжает bare'ом — сервер расставит
            // ресурс сам. Ресурс known только здесь.
            ft_state.s5b_local_full = Some(bound_jid.to_string());
            if upload_config.s5b_enabled && ft_state.s5b_proxy.is_none() {
                s5b_discover(client, ft_state, local_jid).await;
            }

            if resumed {
                tracing::info!("Online as {bound_jid} (SM resume succeeded)");
            } else {
                tracing::info!("Online as {bound_jid} (fresh session)");
            }
            // Пробрасываем SM-статус в TUI
            let _ = event_tx.send(XmppEvent::SmStatus {
                active: true,
                resumed,
            });
            // Пробрасываем OX-статус (и fingerprint, если есть) в TUI
            let fpr = ox_state.fingerprint();
            let _ = event_tx.send(XmppEvent::OxStatus {
                active: ox_state.is_active(),
                fingerprint: fpr,
            });
            // Аккаунтный режим шифрования — тем же порядком: TUI рисует его в
            // `/ox` и `/status`, а до этой строки не знает, что включили.
            let _ = event_tx.send(XmppEvent::OxEncryptSet {
                contact: None,
                mode: ox_mode_label(ox_state.encrypt).to_string(),
            });

            // Отправляем присутствие «available для чата»
            let mut pres = Presence::new(PresenceType::None);
            pres.show = Some(PresenceShow::Chat);
            if let Err(e) = client.send_stanza(pres.into()).await {
                tracing::error!("Failed to send presence: {e}");
            }

            // MAM (XEP-0313): докачка окна офлайна. После успешного SM-resume
            // окна нет — сервер уже доставил всё, что накопилось за блэкаут.
            if mam_config.enabled && !resumed {
                let last_seen = history
                    .lock()
                    .ok()
                    .and_then(|h| h.last_timestamp().ok())
                    .flatten();
                match mam_start(mam_config, last_seen, now_unix()) {
                    Some(start) => {
                        match local_jid.parse::<BareJid>() {
                            Ok(bare) => {
                                // Личный архив одним общим запросом не
                                // запрашиваем — он создаёт буферы для всех
                                // контактов разом. Вместо этого каждый буфер
                                // запрашивает свой MAM при активации.
                                for room in joined_rooms.iter() {
                                    if let Err(e) = request_mam_for_jid(
                                        client, &room.clone().into(), Some(&start),
                                        mam_config.max_stanzas, None, true, &bare, mam_targets, false, None, None,
                                    ).await {
                                        tracing::warn!("MAM request for room {room} failed: {e}");
                                    }
                                }
                            },
                            Err(_) => tracing::warn!("Cannot parse local JID for MAM query"),
                        }
                    }
                    None => tracing::warn!("MAM: границу выборки не вычислить, пропускаем"),
                }
            }

            // Fresh session: повторно входим во все MUC-комнаты, в которых
            // состояли до разрыва. Сервер persist (ejabberd с mod_muc_room_db)
            // мог уже очистить occupant'ов и прислать unavailable — без нового
            // join-присутствия мы навсегда останемся вне комнаты, хотя
            // `joined_rooms` считает иначе. При SM-resume сервер восстановил
            // occupancy сам, повторный вход не нужен.
            if !resumed {
                for room in joined_rooms.iter() {
                    let nick = nick_states
                        .get(room)
                        .map(|s| s.base.as_str())
                        .or_else(|| bookmark_engine.nick_for(room.as_str()))
                        .or_else(|| account_nick)
                        .or_else(|| jid_localpart(local_jid))
                        .unwrap_or(DEFAULT_MUC_NICK);
                    let full_jid = format!("{room}/{nick}");
                    match Jid::from_str(&full_jid) {
                        Ok(to) => {
                            let pres = muc_join_presence(to);
                            if let Err(e) = client.send_stanza(pres.into()).await {
                                tracing::warn!("Re-join MUC {room} failed: {e}");
                            } else {
                                tracing::info!("Re-joined MUC {room} as {nick}");
                            }
                        }
                        Err(e) => {
                            tracing::warn!("Re-join MUC rejected '{full_jid}': {e}")
                        }
                    }
                }
            }

            // Carbons (XEP-0280): включить пересылку сообщений с других ресурсов
            if let Err(e) = enable_carbons(client).await {
                tracing::warn!("Carbons enable failed (server may not support it): {e}");
            }

            // Roster (RFC 6121): запрос списка контактов с группами. IQ уходит
            // после всего остального — он не влияет на видимый функционал,
            // а сервер может отвечать с задержкой.
            let roster_query = minidom::Element::builder("query", ns::ROSTER).build();
            let roster_header = IqHeader {
                from: None,
                to: None,
                id: format!("roster-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
            };
            let roster_iq = Iq::assemble(roster_header, IqPayload::Get(roster_query));
            if let Err(e) = client.send_stanza(roster_iq.into()).await {
                tracing::error!("Failed to request roster: {e}");
            }

            // Bookmarks (XEP-0402): запрос PEP-букмарков на connect.
            // Всегда загружаем — даже без autojoin список полезен для `/bookmarks`.
            if let Some(cmd) = bookmark_engine.build_request_iq(local_jid) {
                if let XmppCommand::SendStanza(stanza) = cmd {
                    if let Err(e) = client.send_stanza(stanza).await {
                        tracing::warn!("Failed to request bookmarks: {e}");
                    }
                }
            }

            // MAM preferences (XEP-0441): заодно спрашиваем, что сервер вообще
            // изволит архивировать. Сама выгрузка этого различия не несёт:
            // `<fin complete='true'/>` выглядит одинаково и когда архив пуст,
            // и когда разговор не пишется вовсе. Сервер без XEP-0441 ответит
            // ошибкой — она проигнорирована намеренно, политики просто не будет
            // и пустой архив останется без объяснения (см. App::mam_prefs).
            let prefs_id = format!(
                "mam-prefs-{}",
                PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let prefs_iq = prefs_get_xml(&prefs_id)
                .parse::<minidom::Element>()
                .ok()
                .and_then(|el| Iq::try_from(el).ok());
            match prefs_iq {
                Some(iq) => {
                    if let Err(e) = client.send_stanza(iq.into()).await {
                        tracing::warn!("Failed to request MAM prefs: {e}");
                    }
                }
                None => {
                    tracing::warn!("MAM prefs: запрос не собрался, пустой архив останется необъяснённым");
                }
            }

            true
        }
        Event::Stanza(stanza) => {
            // Stanza — это enum из xmpp-parsers:
            //   Stanza::Message(Message)
            //   Stanza::Presence(Presence)
            //   Stanza::Iq(Iq)
            //
            // `/rawxml`: журнал смотрит на станцию до разбора — ниже `match`
            // забирает её из переменной по частям, а сериализатору нужна станция
            // целиком. Выключенный журнал стоит одну атомарную проверку и ни
            // одной аллокации.
            if STANZA_LOG.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = event_tx.send(XmppEvent::StanzaLogged {
                    stanza: stanza_to_text(&stanza),
                });
            }
            match stanza {
                // `mut`: расшифрованный plaintext подкладывается обратно в
                // `bodies` — UI читает тело из станса, а не из события.
                Stanza::Message(mut msg) => {
                    // MAM (XEP-0313) archived message?
                    if let Some(archived) = extract_mam_forwarded(&msg) {
                        let Archived {
                            from,
                            type_,
                            to,
                            body,
                            ox,
                            ids,
                            stamp,
                            no_store,
                            queryid,
                        } = archived;
                        // Собеседник и направление архивной строки — в
                        // `archived_peer`: там разобран и коварный случай реплики
                        // моей комнатной станции из личного архива (`type='groupchat'`
                        // при моём `from`), которую П.3 приносит второй запрос.
                        let (peer, mine, groupchat) =
                            archived_peer(&from, to.as_ref(), &type_, local_jid);
                        // OX (XEP-0373): расшифровываем до дедупликации и
                        // записи — в базу обязан лечь plaintext, иначе `/search`
                        // и повторная выкладка показывали бы заглушку там, где
                        // текст давным-давно читается.
                        let body =
                            match ox_open_incoming(ox, &from, mine, ox_state, event_tx) {
                                Some(plain) => plain,
                                None => body,
                            };
                        // Разговор, который просили: `queryid` обёртки — id того
                        // `<iq/>`, на который сервер отвечает (XEP-0313 §6.3), а
                        // `mam_targets` помнит цель запроса под этим id. Реплика
                        // из чужого разговора — это ответ на запрос без
                        // `with`-фильтра, и в чужую историю она не ложится и
                        // чужую вкладку не поднимает (замер 2026-12-23 на
                        // ejabberd: `/mam fillgaps` в одном чате принёс девять
                        // строк контакта, которого в разговоре не было). Сверяем
                        // только когда сверять есть с чем — сервер, не вернувший
                        // `queryid`, не судим: тогда единственная защита это сам
                        // фильтр в запросе.
                        let asked =
                            archive_scope_violation(queryid.as_deref(), &peer, mam_targets);
                        let out_of_scope = asked.is_some();
                        // В TUI — только новое: выкладка архива после рестарта
                        // иначе прокрутила бы недавний разговор вторично.
                        // Причина «не показывать» бывает трёх сортов, и лишь
                        // один из них обязан кормить движок MAM: чужой разговор
                        // — ответ про другой интервал, `<no-store/>` — станция,
                        // которой для нас не существует, а вот дубль из
                        // истории — строка, которую сервер выдал именно на этот
                        // запрос.
                        let mut known_in_history = false;
                        let fresh = if let Some(asked) = asked {
                            tracing::warn!(
                                "MAM: реплика от {peer} не относится к запрошенному \
                                 разговору {asked} (запрос {queryid:?} без `with`-фильтра?) \
                                 — в историю и ленту не идёт"
                            );
                            false
                        } else if no_store {
                            // XEP-0334: отправитель просил станцию не сохранять.
                            // Не показываем и мы: без записи не остается ключа
                            // дедупликации, а выкладка архива повторяется при
                            // каждом заходе — без `<no-store/>` эта строка
                            // выезжала бы в ленту заново, и ровно она-то
                            // отличалась бы от всех прочих тем, что её нельзя
                            // ни потерять, ни вывести один раз.
                            tracing::debug!("MAM: станция помечена <no-store/>, в историю не идёт");
                            false
                        } else if stores_in_history(groupchat, mam_config.log_muc) {
                            // Автор архивной реплики разбивается ровно так же,
                            // как в живой ленте (`split_muc_from`): подпись
                            // строки из базы должна совпадать с подписью живой
                            // копии той же станции, иначе дедуп её не узнает и
                            // выкладка удвоит показанное.
                            let author_jid = from.to_string();
                            let author_nick = groupchat.then(|| split_muc_from(&from).1);
                            let shown = store_message(
                                history,
                                local_jid,
                                &peer,
                                &body,
                                if mine { Direction::Outgoing } else { Direction::Incoming },
                                stamp,
                                &ids,
                                &Author::new(author_jid, author_nick.as_deref()),
                            )
                            .show();
                            known_in_history = !shown;
                            shown
                        } else {
                            // `log_muc = false`: в базу комнатное не пишем,
                            // дедуплицировать нечем — показываем всё.
                            true
                        };
                        if !fresh {
                            if known_in_history {
                                // Станция уже в ленте и в базе, показывать
                                // нечего — но сервер выдал её на ЭТОТ запрос, и
                                // движок обязан это увидеть, иначе страница из
                                // одних дублей будет объявлена пустотой.
                                let chat = if groupchat {
                                    split_muc_from(&from).0
                                } else {
                                    peer.clone()
                                };
                                let _ = event_tx.send(XmppEvent::MamRowKnown { chat, stamp });
                            }
                            if !out_of_scope {
                                tracing::debug!("MAM: такая станза уже в истории, показ пропускаем");
                            }
                            // У чужой станции своя причина — она уже в
                            // предупреждении выше, врать про дедупликацию ни к чему.
                        } else if groupchat {
                            // Ник отдельно, как в живом groupchat: TUI сам рисует
                            // `<ник> текст`, прежняя вставка «ник: » удваивала его.
                            let (room, nick) = split_muc_from(&from);
                            let _ = event_tx.send(XmppEvent::RoomMessage {
                                room, nick, body, stamp,
                            });
                        } else if mine {
                            let peer_jid = to.clone().unwrap_or_else(|| from.clone());
                            tracing::debug!(
                                "MAM mine=true: from={from} to={to:?} peer={peer_jid} body_len={} fresh={fresh} stamp={stamp:?} ids={:?}",
                                body.len(), ids,
                            );
                            let _ = event_tx.send(XmppEvent::OwnMessage {
                                peer: peer_jid,
                                body,
                                stamp,
                            });
                        } else {
                            let mut forwarded_msg = Message::new(to);
                            forwarded_msg.type_ = type_;
                            forwarded_msg.bodies.insert(
                                xmpp_parsers::message::Lang::default(),
                                body,
                            );
                            let _ = event_tx.send(XmppEvent::Message(forwarded_msg, from, stamp));
                        }
                    // Carbons (XEP-0280) forwarded message?
                    } else if let Some(carbon) = extract_carbons(&msg) {
                        // Безопасность (CVE-2017-5591): сервер ДОЛЖЕН слать
                        // carbon с from=наш-голый-JID (§5). Иначе — подделка.
                        let from_ok = msg.from.as_ref().is_some_and(|f| {
                            f.to_bare().to_string() == bare_key(local_jid)
                        });
                        if !from_ok {
                            let from = msg.from.as_ref()
                                .map(|j| j.to_string()).unwrap_or_default();
                            tracing::warn!("Carbon from {from} != our bare JID — forged, dropping");
                            return true;
                        }
                        let Carbon { sent, inner, from, mut body, ids, stamp } = carbon;
                        // OX (XEP-0373): шифротекст читаем до истории и ленты.
                        // Для `<sent/>` автор станции — мы сами, поэтому и
                        // проверяем её своим ключом (`sent`), а не ключом
                        // собеседника: `from` здесь именно он.
                        if let Some(plain) = ox_open_incoming(
                            extract_ox_payload(&inner),
                            &from,
                            sent,
                            ox_state,
                            event_tx,
                        ) {
                            body = plain;
                        }
                        // Для `<sent/>` собеседник — получатель моей же станции,
                        // для `<received/>` — автор. Направление раньше всегда было
                        // Incoming, и моя реплика с другого устройства уезжала в
                        // историю как чужая.
                        let peer = if sent {
                            inner.to.clone().unwrap_or_else(|| from.clone())
                        } else {
                            from.clone()
                        };
                        // XEP-0334: `<no-store/>` на пересланной станции — та же
                        // просьба, что и на живой. Показуем (доставка карбона
                        // одиночна, удвоить её нечем), в базу не пишем.
                        let fresh = if payloads_no_store(&inner.payloads) {
                            tracing::debug!("Carbons: копия помечена <no-store/>, в историю не идёт");
                            true
                        } else {
                            store_message(
                                history,
                                local_jid,
                                &peer.to_bare().to_string(),
                                &body,
                                if sent { Direction::Outgoing } else { Direction::Incoming },
                                stamp,
                                &ids,
                                // Автор — `from` пересланной станции: у
                                // `<sent/>` это мы сами (с ресурсом — видно, с
                                // какого девайса ушло), у `<received/>` —
                                // собеседник. Groupchat карбоны не пересылаются
                                // (XEP-0280 §4), ника тут не бывает.
                                &Author::new(
                                    inner
                                        .from
                                        .as_ref()
                                        .map(|j| j.to_string())
                                        .unwrap_or_else(|| from.to_string()),
                                    None,
                                ),
                            )
                            .show()
                        };
                        tracing::debug!(
                            "Carbons: sent={sent} peer={peer} body_len={} fresh={fresh} stamp={stamp:?} ids={:?}",
                            body.len(), ids,
                        );
                        // Эхо уже нарисовано локально в момент отправки, а
                        // `<received/>` с другого девайса мог прийти и раньше
                        // MAM-выгрузки — второй показ удвоил бы строку.
                        if fresh {
                            // OX (XEP-0373): проверить подпись на forwarded
                            // сообщении, если оно входящее.
                            if !sent {
                                check_ox_signature(
                                    &inner,
                                    ox_state,
                                    &from,
                                    &body,
                                    event_tx,
                                );
                            }
                            if sent {
                                let _ = event_tx.send(XmppEvent::OwnMessage { peer, body, stamp });
                            } else if body.is_empty() {
                                // Carbon без body: chat state, receipt, marker или subject
                                if let Some(state) = extract_chat_state(&inner) {
                                    let _ = event_tx.send(
                                        XmppEvent::ChatState { from, state },
                                    );
                                } else if let Some(receipt_id) = extract_receipt(&inner) {
                                    let _ = event_tx.send(
                                        XmppEvent::MessageReceipt {
                                            id: receipt_id, from,
                                        },
                                    );
                                } else if has_receipt_request(&inner) {
                                    // Запрос подтверждения без body (край маловероятно,
                                    // но теоретически возможно).
                                    if should_answer_receipt(&inner, local_jid) {
                                        let receipt_id = inner.id.as_ref()
                                            .map(|id| id.0.as_str());
                                        send_receipt(client, &from, receipt_id).await;
                                    }
                                } else if let Some(marker) = extract_chat_marker(&inner) {
                                    // Chat marker (XEP-0333): контакт отметил
                                    // сообщение как полученное/прочитанное.
                                    let _ = event_tx.send(
                                        XmppEvent::ChatMarker {
                                            from,
                                            marker: marker.0,
                                            marker_id: marker.1,
                                        },
                                    );
                                } else if let Some(subject) = inner.subjects
                                    .values().next()
                                {
                                    // Subject без body (XEP-0045 §8.1 style
                                    // для 1-на-1, хотя обычно тема только в
                                    // комнатах). Показываем как обычное
                                    // сообщение с телом из subject.
                                    let mut synthetic = Message::new(
                                        inner.to.clone(),
                                    );
                                    synthetic.type_ = inner.type_.clone();
                                    synthetic.bodies.insert(
                                        xmpp_parsers::message::Lang::default(),
                                        format!("Subject: {subject}"),
                                    );
                                    let _ = event_tx.send(
                                        XmppEvent::Message(synthetic, from, stamp),
                                    );
                                } else {
                                    let _ = event_tx.send(
                                        XmppEvent::Message(inner, from, stamp),
                                    );
                                }
                            } else {
                                // XEP-0184: ответить на запрос подтверждения
                                // внутри carbon-пересланного сообщения до
                                // отправки события (inner уходит в Message).
                                if should_answer_receipt(&inner, local_jid) {
                                    let receipt_id = inner.id.as_ref()
                                        .map(|id| id.0.as_str());
                                    send_receipt(client, &from, receipt_id).await;
                                }
                                let _ = event_tx.send(
                                    XmppEvent::Message(inner, from, stamp),
                                );
                            }
                        } else {
                            tracing::debug!("Carbons: станза уже в истории, показ пропускаем");
                        }
                    } else {
                        let from_known = msg.from.is_some();
                        let from = msg.from.clone()
                            .unwrap_or_else(default_jid);

                        // Implicit subscription (RFC 6121 §3.2): приехал личный
                        // чат от контакта, на присутствие которого мы не
                        // подписаны, — просим подписку сами. Без этого шага
                        // сервер не шлёт presence контакта вообще: ни `show`,
                        // ни `<status/>` — заголовок чата и ростер навсегда
                        // остаются в «ничего не видно».
                        if let Some(sub) =
                            implicit_subscribe(&msg, &from, local_jid, presence_wanted)
                        {
                            if let Err(e) = client.send_stanza(sub.into()).await {
                                tracing::warn!("presence subscribe to {from} failed: {e}");
                            } else {
                                tracing::info!("presence subscribe sent to {}", from.to_bare());
                            }
                        }

                        // XEP-0373: контакт опубликовал публичный ключ. Это
                        // единственный источник, из которого клиент узнаёт чужой
                        // ключ: пока станция не разбиралась, `ox_key_cache` был
                        // пуст вечно, и подписи входящих не проверялись ни разу.
                        if cache_pep_key(&msg, &from, ox_state, event_tx) {
                            return true;
                        }

                        // XEP-0402: PEP-уведомление об изменении букмарков.
                        if handle_bookmark_pep_event(
                            &msg,
                            bookmark_engine,
                            client,
                            bookmarks_config,
                            account_nick,
                            local_jid,
                        ).await {
                            // Отправляем событие в TUI для обновления UI
                            let items = bookmark_engine.all()
                                .into_iter()
                                .cloned()
                                .collect();
                            let _ = event_tx.send(XmppEvent::BookmarksUpdated { items });
                            return true;
                        }

                        // XEP-0107: настроение, опубликованное через PEP
                        // (`<message type='headline'>` с pubsub-событием на
                        // узел mood). Так его рассылают реальные клиенты;
                        // legacy-форма «mood внутри каждого чата» разбирается
                        // ниже, в основной ветке. Станция без тела — глотаем
                        // её здесь, иначе пустое сообщение завело бы буфер.
                        if let Some((variant, text)) = extract_pep_mood(&msg) {
                            let _ = event_tx.send(XmppEvent::MoodReceived {
                                from: from.clone(),
                                mood: format!("{variant:?}"),
                                text,
                            });
                            return true;
                        }

                        // XEP-0184: входящее подтверждение доставки?
                        if let Some(receipt_id) = extract_receipt(&msg) {
                            let _ = event_tx.send(XmppEvent::MessageReceipt {
                                id: receipt_id,
                                from,
                            });
                            return true;
                        }

                        // XEP-0184: запрос подтверждения — отвечаем
                        // автоматически, но не комнатный (`should_answer_receipt`)
                        if should_answer_receipt(&msg, local_jid) {
                            let receipt_id = msg.id.as_ref().map(|id| id.0.as_str());
                            send_receipt(client, &from, receipt_id).await;
                        }

                        // Chat State (XEP-0085) notification без body?
                        if msg.bodies.is_empty() {
                            if let Some(state) = extract_chat_state(&msg) {
                                let _ = event_tx.send(XmppEvent::ChatState { from, state });
                                return true;
                            }
                            // Chat Marker (XEP-0333) без body?
                            if let Some((marker, mid)) = extract_chat_marker(&msg) {
                                let _ = event_tx.send(
                                    XmppEvent::ChatMarker { from, marker, marker_id: mid },
                                );
                                return true;
                            }
                            // Subject без body. В `groupchat`-станции это смена
                            // темы комнаты (XEP-0045 §8.1) — событие комнаты.
                            // Проверки `type` здесь не было («ушло бы в RoomTopic
                            // выше» — выше не было ничего), поэтому станция
                            // превращалась в личное сообщение с телом
                            // `Subject: …`, а `conversation_key` на адресе
                            // `room@conf/ник` заводил второй буфер одной комнаты.
                            if let Some((room, nick, topic)) = room_topic_of(&msg, &from) {
                                let _ = event_tx.send(XmppEvent::RoomTopic { room, nick, topic });
                                return true;
                            }
                            if let Some(subject) = msg.subjects.values().next() {
                                let mut synthetic = Message::new(None);
                                synthetic.type_ = msg.type_.clone();
                                synthetic.bodies.insert(
                                    xmpp_parsers::message::Lang::default(),
                                    format!("Subject: {subject}"),
                                );
                                let _ = event_tx.send(XmppEvent::Message(synthetic, from, None));
                                return true;
                            }
                        }

                        // MUC groupchat message?
                        if msg.type_ == xmpp_parsers::message::MessageType::Groupchat {
                            let (room, nick) = split_muc_from(&from);
                            // Смена темы — та же groupchat-станция, только с
                            // `<subject/>` вместо `<body/>`. Раньше тема просто
                            // пропадала: `<body/>` пустой, в комнату уходила
                            // строка «nick> » без текста, а саму перемену не
                            // видел никто.
                            if let Some(topic) = extract_room_topic(&msg) {
                                let _ = event_tx.send(XmppEvent::RoomTopic { room, nick, topic });
                                return true;
                            }
                            let body = msg.get_best_body_cloned(vec![])
                                .map(|(_, b)| b)
                                .unwrap_or_default();
                            let ids = message_ids(&msg);
                            // Вердикт показа — до записи: сама запись
                            // регистрирует id станции в `message_ids`, и
                            // проверять после неё значило бы принять любую
                            // комнатную реплику за уже показанную.
                            let show = room_message_is_new(history, &ids);
                            // Извлекаем stamp ДО условий — нужен и в истории,
                            // и в RoomMessage для oldest_stamp/clear_exhausted.
                            let stamp = extract_delay(&msg);
                            // Комнатное сообщение: в историю — только по log_muc
                            // и только если отправитель не попросил `<no-store/>`
                            // (XEP-0334); показать его при этом всё равно надо.
                            if stores_in_history(true, mam_config.log_muc)
                                && !payloads_no_store(&msg.payloads)
                            {
                                store_message(
                                    history,
                                    local_jid,
                                    &room,
                                    &body,
                                    Direction::Incoming,
                                    stamp,
                                    &ids,
                                    // Полный `from` = `комната/ник`: ник в
                                    // ключ разговора (`room`) не входит, и без
                                    // этой колонки он терялся вместе с
                                    // подписантом реплики.
                                    &Author::new(from.to_string(), Some(&nick)),
                                );
                            }
                            if show {
                                let _ = event_tx.send(XmppEvent::RoomMessage {
                                    room, nick, body, stamp,
                                });
                            } else {
                                tracing::debug!(
                                    "MUC: сервис вернул мою же станцию, показ пропускаем"
                                );
                            }
                        } else {
                            let body = msg.get_best_body_cloned(vec![])
                                .map(|(_, b)| b)
                                .unwrap_or_default();
                            let stamp = extract_delay(&msg);
                            let ids = message_ids(&msg);
                            let mine = from_known && is_own(&from, local_jid);
                            // Ключ разговора — собеседник. Для станзы без `from`
                            // служебный `unknown@invalid` в историю не пишем: он
                            // засорял бы `/search` фантомным контактом.
                            let peer = if mine {
                                msg.to.clone().unwrap_or_else(|| from.clone())
                            } else {
                                from.clone()
                            };
                            // OX (XEP-0373): шифротекст читаем до истории и до
                            // ленты — иначе и туда, и туда уехал бы base64 из
                            // `<body/>`-заглушки. Plaintext возвращается в то же
                            // тело и подкладывается в станс: UI берёт текст из
                            // `msg.bodies`, а не из отдельного события.
                            let body = match ox_open_incoming(
                                extract_ox_payload(&msg),
                                &from,
                                mine,
                                ox_state,
                                event_tx,
                            ) {
                                Some(plain) => {
                                    msg.bodies.clear();
                                    msg.bodies.insert(
                                        xmpp_parsers::message::Lang::default(),
                                        plain.clone(),
                                    );
                                    plain
                                }
                                None => body,
                            };
                            // XEP-0334: `<no-store/>` — в историю не идёт, но в
                            // ленту идёт: просьба была о хранении, а не о
                            // показе.
                            if from_known && !payloads_no_store(&msg.payloads) {
                                store_message(
                                    history,
                                    local_jid,
                                    // Ключ разговора — булос: MAM-строки пишутся
                                    // так, и `/search` по голому адресу обязан
                                    // находить живые строки.
                                    &peer.to_bare().to_string(),
                                    &body,
                                    if mine { Direction::Outgoing } else { Direction::Incoming },
                                    stamp,
                                    &ids,
                                    // Ника нет: в личной переписке ресурс
                                    // (`peer/mobile`) — устройство, а не имя.
                                    &Author::new(from.to_string(), None),
                                );
                            }

                            // OX (XEP-0373): проверка подписи входящего сообщения
                            check_ox_signature(&msg, ox_state, &from, &body, event_tx);

                            // Извлекаем настроение (XEP-0107) до перемещения msg/from
                            let mood = extract_mood(&msg);
                            let mood_from = from.clone();
                            // Серверный эхо-показ моего же сообщения (некоторые
                            // шлюзы присылают его обычным `<message/>`, без
                            // carbons) — тоже OwnMessage, иначе открылся бы буфер
                            // «сам с собой».
                            let _ = event_tx.send(if mine {
                                XmppEvent::OwnMessage { peer, body, stamp }
                            } else {
                                XmppEvent::Message(msg, from, stamp)
                            });
                            if let Some((mood_variant, mood_text)) = mood {
                                let _ = event_tx.send(XmppEvent::MoodReceived {
                                    from: mood_from,
                                    mood: format!("{mood_variant:?}"),
                                    text: mood_text,
                                });
                            }
                        }
                    }
                }
                Stanza::Presence(pres) => {
                    let from = pres.from.clone()
                        .unwrap_or_else(default_jid);

                    // RFC 6121 §3.2.1/§3.3: на входящий `subscribe` отвечаем
                    // `subscribed` и просим подписку взамен. Клиент не умеет
                    // спрашивать человека про подписку, а без подтверждения
                    // сервер не доставлял нам ни одно последующее присутствие
                    // контакта — статус и настроение в UI не появлялись никогда.
                    for reply in subscription_replies(&pres, &from, local_jid) {
                        // Имя типа — с провода, не из `Debug`: тот печатал
                        // «Subscribed» там, где на сокет ушло «subscribed».
                        let kind = presence_type_name(&reply.type_);
                        let to = match reply.to.clone() {
                            Some(t) => t.to_string(),
                            None => String::new(),
                        };
                        if let Err(e) = client.send_stanza(reply.into()).await {
                            tracing::warn!("presence {kind} to {to} failed: {e}");
                        } else {
                            tracing::info!("presence {kind} sent to {to}");
                        }
                    }
                    // `subscribed` — сервер открыл доставку: запоминаем, чтобы
                    // implicit-подписка не просила то же повторно. Отписка —
                    // снимаем отметку: следующий чат от контакта восстановит
                    // подписку, если человек её не запрещал.
                    match pres.type_ {
                        PresenceType::Subscribed => {
                            presence_wanted.insert(from.to_bare().to_string());
                        }
                        PresenceType::Unsubscribe | PresenceType::Unsubscribed => {
                            presence_wanted.remove(&from.to_bare().to_string());
                        }
                        _ => {}
                    }

                    match room_presence_signal(&pres, &from, joined_rooms) {
                        Some(ev) => {
                            let _ = event_tx.send(ev);
                            // Кем мы стоим в комнате, решает сервер: его
                            // собственная станция с кодом 110 перекрывает и
                            // ник из закладки, и ник, который мы сами попросили
                            // через /nick — включая молчаливую поправку (210).
                            if let Some(nick_ev) = own_nick_event(&pres, &from) {
                                // Ник принят: база лестницы — теперь он, а
                                // счётчик попыток обнулён.
                                let (_, accepted) = split_muc_from(&from);
                                let state = nick_states.entry(from.to_bare()).or_default();
                                state.entered = true;
                                state.base = accepted.clone();
                                state.sent = 0;
                                let _ = event_tx.send(nick_ev);
                                // Участие подтверждено — видно только отсюда:
                                // `Joined MUC` печатается в явном `/join` в
                                // момент отправки станции, а авто-вход вообще
                                // ничего не печатает, кроме своей строки. Без
                                // этой записи журнал не отличает «presence
                                // отправили» от «сервер пустил в комнату»
                                // (2026-12-24, П.1: на обоих серверах
                                // авто-вход проходит, а доказать это было
                                // нечем).
                                tracing::info!(
                                    "MUC presence accepted: {} as {accepted}",
                                    from.to_bare()
                                );
                                // Переживает реконнект ник только в закладке:
                                // autojoin читает `nick` из неё, а не из нашей
                                // памяти. Комната без закладки остаётся
                                // нетронутой — заводить её из-за ника никто не
                                // просил.
                                let room_bare = from.to_bare();
                                if let Some(bm) = bookmark_engine.set_nick(&room_bare, &accepted) {
                                    if let Some(XmppCommand::SendStanza(stanza)) =
                                        bookmark_engine.build_publish_iq(local_jid, &bm)
                                    {
                                        if let Err(e) = client.send_stanza(stanza).await {
                                            tracing::warn!(
                                                "Cannot save nick '{accepted}' into the \
                                                 bookmark of {room_bare}: {e}"
                                            );
                                        }
                                    }
                                    let items =
                                        bookmark_engine.all().into_iter().cloned().collect();
                                    let _ = event_tx.send(XmppEvent::BookmarksUpdated { items });
                                }
                            }
                        }
                        None => {
                            match refused_nick_event(&pres, &from, joined_rooms) {
                                Some(refusal) => {
                                    let bare = from.to_bare();
                                    let retry = next_nick_attempt(
                                        nick_states,
                                        &bare,
                                        &refusal.nick,
                                        &refusal.condition,
                                    );
                                    if let Some((nick, rejoin)) = &retry {
                                        retry_nick(client, event_tx, &refusal.room, nick, *rejoin)
                                            .await;
                                    }
                                    let _ = event_tx.send(XmppEvent::RoomNickRefused {
                                        room: refusal.room,
                                        nick: refusal.nick,
                                        reason: refusal.reason,
                                        retry: retry.map(|(n, _)| n),
                                    });
                                }
                                None => {
                                    let _ = event_tx.send(XmppEvent::Presence(pres, from));
                                }
                            }
                        }
                    }
                }
                Stanza::Iq(iq) => {
                    let from = iq.from().cloned();
                    match iq {
                        // Ping (XEP-0199): отвечаем пустым result
                        Iq::Get { id, payload, .. }
                            if payload.is("ping", "urn:xmpp:ping") =>
                        {
                            let result = Iq::empty_result(
                                from.unwrap_or_else(default_jid),
                                id,
                            );
                            if let Err(e) = client.send_stanza(result.into()).await {
                                tracing::error!("Failed to respond to ping: {e}");
                            }
                        }
                        // Неизвестный GET — service-unavailable
                        Iq::Get { id, .. } => {
                            if let Err(e) = client
                                .send_stanza(iq_service_unavailable(id))
                                .await
                            {
                                tracing::error!("Failed to respond to IQ: {e}");
                            }
                        }
                        // Result/Set/Error — пробрасываем в TUI, но сначала
                        // проверяем, не ростер ли это (RFC 6121).
                        // `<fin/>` XEP-0313 §4.2 живёт именно здесь, внутри
                        // `<iq type='result'/>`, а не в сообщении: прежняя
                        // проверка искала его в payloads входящих сообщений и
                        // не срабатывала никогда.
                        other => {
                            // MAM fin (не потребляет other)
                            if let Iq::Result { id, payload: Some(el), .. } = &other {
                                if let Some(page) = mam_fin_page(el) {
                                    // §4.2 появления queryid в `<fin/>` не
                                    // требует (MUST на него лишь у `<result/>`,
                                    // там же), так
                                    // что сверяем только то, что сервер сам
                                    // пожелал показать: чужой идентификатор —
                                    // повод насторожиться в логе, но не повод
                                    // выбросить fin. Адресат ответа — сам IQ id
                                    // (RFC 6120 §8.2.3), ему и верить.
                                    if let Some(qid) = page.queryid.as_deref() {
                                        if qid != id.as_str() {
                                            tracing::warn!("MAM fin {id}: сервер вернул queryid={qid}");
                                        }
                                    }
                                    tracing::debug!(
                                        "MAM archive replay finished ({id}): {} rsm_after={:?} rsm_first={:?}",
                                        page.status, page.rsm_after, page.rsm_first
                                    );
                                    // Финиш добавочного запроса (локальная
                                    // копия архива) в приложение не уходит:
                                    // на этом JID движок ведёт комнатную
                                    // сессию, и чужое «complete» докончило бы
                                    // её досрочно — со всеми выводами о пустоте
                                    // интервала. Свои строки запрос уже принёс.
                                    if is_mam_local_copy_id(id) {
                                        tracing::debug!(
                                            "MAM archive replay finished ({id}): локальная копия, движку не сообщаем"
                                        );
                                        mam_targets.remove(id.as_str());
                                    } else {
                                        let target = mam_targets.remove(id.as_str());
                                        // П.20: за этим адресатом может стоять
                                        // обход, который ведёт соединение, — и
                                        // тогда следующая страница уже ушла на
                                        // провод, прежде чем о финише узнало
                                        // приложение.
                                        if let Some(t) = target.as_ref() {
                                            step_mam_walk(
                                                client, mam_walks, mam_targets, event_tx,
                                                server, t, page.complete,
                                                page.rsm_after.as_deref(),
                                                page.rsm_first.as_deref(),
                                            ).await;
                                        }
                                        let _ = event_tx.send(XmppEvent::MamFinished {
                                            complete: page.complete,
                                            target,
                                            rsm_after: page.rsm_after,
                                            rsm_first: page.rsm_first,
                                            stable: page.stable,
                                        });
                                    }
                                }
                            }

                            // MAM ошибка (условия — RFC 6120 §8.3.3, XEP их не
                            // перечисляет): причина — в статус-буфер, а в движок
                            // идёт MamError, а не MamFinished:
                            // сервер ничего не отдал, и объявлять архив
                            // загруженным (и исчерпанным) — врать пользователю.
                            if let Iq::Error { id, error, .. } = &other {
                                // Отказ от локальной копии архива — не событие
                                // для пользователя: личного архива комнаты
                                // может не быть вовсе (сервер не хранит MUC), и
                                // ворчать на каждый `/mam more` нельзя.
                                if is_mam_local_copy_id(id) {
                                    tracing::debug!(
                                        "MAM local copy unavailable ({id}): {}",
                                        stanza_error_reason(error)
                                    );
                                    mam_targets.remove(id.as_str());
                                } else if id.starts_with("mam-") {
                                    let reason = stanza_error_reason(error);
                                    let msg = format!("⚠ MAM error ({id}): {reason}");
                                    tracing::warn!("{msg}");
                                    let _ = event_tx.send(XmppEvent::SearchResult {
                                        query: None,
                                        items: vec![],
                                        lines: vec![msg],
                                    });
                                    // Сессию всё равно надо снять, иначе она
                                    // зависнет навсегда и has_session
                                    // заблокирует повторные запросы.
                                    let target = mam_targets.remove(id.as_str());
                                    // Проводной обход (П.20) того же адресата
                                    // продолжать нечем: сервер отказал, а
                                    // `<fin/>` на этот запрос не приедет —
                                    // автомат остался бы висеть на ключе.
                                    if let Some(t) = target.as_ref() {
                                        mam_walks.remove(&t.to_bare().to_string());
                                    }
                                    let _ = event_tx.send(XmppEvent::MamError { target, reason });
                                }
                            }

                            // Букмарки (XEP-0402): ответ на IQ get/set/retract.
                            // ID начинается с "bookmarks-".
                            let iq_id = match &other {
                                Iq::Result { id, .. } => id.clone(),
                                _ => String::new(),
                            };
                            if iq_id.starts_with("bookmarks-") {
                                handle_bookmark_iq_result(
                                    bookmark_engine,
                                    &other,
                                    client,
                                    event_tx,
                                    bookmarks_config.autojoin,
                                    joined_rooms,
                                    account_nick,
                                    local_jid,
                                ).await;
                                return true; // Не пробрасывать дальше как Iq-событие
                            }

                            // Предпочтения архивации (XEP-0441). Решение
                            // «архивируется ли этот разговор» принимает TUI —
                            // только там есть ростер, нужный политике
                            // `default='roster'`. Отказ сервера (сервер без
                            // XEP-0441 отвечает `service-unavailable`) под
                            // `mam-prefs-` не подпадает: он уходит дальше как
                            // обычный IQ, чтобы причину не хоронить молча.
                            if iq_id.starts_with("mam-prefs-") {
                                if let Iq::Result { payload: Some(el), .. } = &other {
                                    if let Some(prefs) = parse_prefs(el) {
                                        let _ = event_tx.send(XmppEvent::MamPrefs { prefs });
                                        return true;
                                    }
                                }
                            }

                            // PEP-запрос чужих ключей OpenPGP (XEP-0373 §4).
                            // id читается и у результата, и у отказа (RFC
                            // 6120 §8.3.1): отказ и есть ответ на «где ключи»
                            // — он идёт человеку, а не оседает в debug!.
                            let ox_id = match &other {
                                Iq::Result { id, .. } | Iq::Error { id, .. } => id.as_str(),
                                _ => "",
                            };
                            if ox_state.in_flight_fetch(ox_id) {
                                let steps = match &other {
                                    Iq::Result { payload, .. } => match payload.as_ref() {
                                        Some(el)
                                            if el.is("query", crate::xep_0363::NS_DISCO_ITEMS) =>
                                        {
                                            ox_state.fetch_disco_items(
                                                ox_id,
                                                ox_pep_nodes_from_disco_items(el),
                                            )
                                        }
                                        Some(el) if el.is("pubsub", ns::PUBSUB) => {
                                            ox_state.fetch_items_result(ox_id, Some(el)).map(|s| vec![s])
                                        }
                                        _ => ox_state
                                            .fetch_failed(ox_id, "ответ не похож на запрошенный")
                                            .map(|s| vec![s]),
                                    },
                                    Iq::Error { .. } => ox_state
                                        .fetch_failed(ox_id, &extract_iq_error_text(&other))
                                        .map(|s| vec![s]),
                                    _ => None,
                                };
                                for step in steps.unwrap_or_default() {
                                    ox_fetch_exec(client, ox_state, event_tx, step).await;
                                }
                                return true;
                            }

                            // Вердикт публикации ключа в PEP (XEP-0373 §4.1).
                            // Отпечаток лежит в самом id, трекер не нужен;
                            // успех/причина — строго из ответа сервера. До
                            // этой ветки клиент объявлял «published» в момент
                            // отправки: узел мог быть отвергнут, а лог — нет.
                            let ox_pub = match &other {
                                Iq::Result { id, .. } => id
                                    .strip_prefix("ox-pub-")
                                    .map(|fpr| (fpr.to_string(), true, String::new())),
                                Iq::Error { id, .. } => id.strip_prefix("ox-pub-").map(|fpr| {
                                    (fpr.to_string(), false, extract_iq_error_text(&other))
                                }),
                                _ => None,
                            };
                            if let Some((fpr, ok, detail)) = ox_pub {
                                let _ = event_tx
                                    .send(XmppEvent::OxKeyPublished { fpr, ok, detail });
                                return true;
                            }

                            // HTTP Upload (XEP-0363): слот разбираем здесь, а
                            // поиск сервиса — целиком машина `upload_route`.
                            // Маршрут берём из `iq_route`, а не из `iq_id`:
                            // отказ приходит с тем же id, что и запрос (RFC
                            // 6120 §8.3.1), а `iq_id` читается только у
                            // результата — отказ сервера не попадал бы ни в
                            // одну ветку и загрузка висла навечно.
                            //
                            // Транспорт на этих id ворчит в DEBUG «no active
                            // tracker for this tuple»: он не владелец запроса,
                            // FT-машина узнаёт станции по префиксу id, а не по
                            // зарегистрированному IQ-трекеру. Ворчание — шум,
                            // а не потерянный ответ.
                            let ft_route = iq_route(&other);
                            if let IqRoute::UploadSlot { ref id } = ft_route {
                                let handled = handle_ft_iq(
                                    &other, id, event_tx, ft_state,
                                ).await;
                                if handled {
                                    return true;
                                }
                            }

                            let ft_search = matches!(
                                ft_route,
                                IqRoute::UploadDiscovery { .. } | IqRoute::UploadProbe { .. }
                            );
                            if ft_search {
                                let server = upload_server(local_jid);
                                if let Some(step) = upload_route(&other, ft_state, &server) {
                                    for ev in step.events {
                                        let _ = event_tx.send(XmppEvent::FileTransfer(ev));
                                    }
                                    for probe in step.out {
                                        let sent = send_disco_get(
                                            client,
                                            probe.to.clone(),
                                            probe.id.clone(),
                                            xep_0363::NS_DISCO_INFO,
                                        )
                                        .await;
                                        if let Err(e) = sent {
                                            tracing::warn!(
                                                "disco#info upload probe for {} failed: {e}",
                                                probe.to
                                            );
                                            // Непосланный зонд мёртв: без него
                                            // поиск может считаться законченным.
                                            ft_state.upload_probes.remove(&probe.id);
                                            if ft_state.upload_probes.is_empty() {
                                                ft_state.discovery_in_flight = false;
                                                let _ = event_tx.send(XmppEvent::FileTransfer(
                                                    FtEvent::UploadServiceDiscoveryFailed {
                                                        error: format!(
                                                            "Failed to ask {} about HTTP Upload: {e}",
                                                            probe.to
                                                        ),
                                                    },
                                                ));
                                            }
                                        }
                                    }
                                    return true;
                                }
                            }

                            // IBB (XEP-0047): результаты Open / Data / Close.
                            // Машина чистая (см. `ibb_route`) — станции отсюда.
                            if let Some(step) = ibb_route(&other, ft_state) {
                                for ev in step.events {
                                    let _ = event_tx.send(XmppEvent::FileTransfer(ev));
                                }
                                for out in step.out {
                                    let header = IqHeader {
                                        from: None,
                                        to: Some(out.to),
                                        id: out.id,
                                    };
                                    let stanza =
                                        Iq::assemble(header, IqPayload::Set(out.payload));
                                    if let Err(e) = client.send_stanza(stanza.into()).await {
                                        tracing::error!("IBB send failed: {e}");
                                        ft_state.outgoing_ibb.remove(&out.sid);
                                        let _ = event_tx.send(XmppEvent::FileTransfer(
                                            FtEvent::IbbSessionFailed {
                                                sid: out.sid,
                                                error: format!("Failed to send IBB stanza: {e}"),
                                            },
                                        ));
                                    }
                                }
                                return true;
                            }

                            // XEP-0065: offer, ответы прокси и disco-зонды —
                            // обычные IQ; машина `s5b_route` узнаёт их по id и
                            // NS запроса, транспорт (зонды, отказы, задачи с
                            // сокетами) здесь. Политика читается из
                            // FT_S5B_ACCEPT на каждую станцию: это выключатель
                            // симуляций и отладки, а не пользовательский конфиг.
                            {
                                let accept = std::env::var("FT_S5B_ACCEPT")
                                    .unwrap_or_else(|_| "off".to_string());
                                let trusted = match &other {
                                    Iq::Set { from: Some(from), .. } => s5b_accept_wanted(
                                        &accept,
                                        from.to_bare().as_str(),
                                        history,
                                    ),
                                    _ => false,
                                };
                                if let Some(step) =
                                    s5b_route(&other, ft_state, server.as_str(), &accept, trusted)
                                {
                                    for probe in step.out {
                                        if let Err(e) = send_disco_get(
                                            client,
                                            probe.to.clone(),
                                            probe.id.clone(),
                                            probe.ns,
                                        )
                                        .await
                                        {
                                            ft_state.s5b_probes.remove(&probe.id);
                                            ft_state.s5b_addr_probes.remove(&probe.id);
                                            tracing::warn!(
                                                "SOCKS5 probe {} failed to send: {e}",
                                                probe.id
                                            );
                                        }
                                    }
                                    let mut discovered = false;
                                    for ev in step.events {
                                        if matches!(ev, FtEvent::S5bProxyDiscovered { .. }) {
                                            discovered = true;
                                        }
                                        let _ = event_tx.send(XmppEvent::FileTransfer(ev));
                                    }
                                    for r in step.reject {
                                        let stanza = s5b_reject_stanza(r.id, r.cond, r.to);
                                        if cmd_tx.send(XmppCommand::SendStanza(stanza)).is_err() {
                                            tracing::warn!("S5B refusal dropped: connection gone");
                                        }
                                    }
                                    for (sid, used) in step.wake {
                                        s5b_session_wake(&sid, S5bCtl::Start { used });
                                    }
                                    for (sid, reason) in step.abort {
                                        s5b_session_wake(&sid, S5bCtl::Abort(reason));
                                    }
                                    for (sid, err) in step.activate {
                                        match err {
                                            None => s5b_session_wake(&sid, S5bCtl::Activated),
                                            Some(reason) => {
                                                s5b_session_wake(&sid, S5bCtl::Abort(reason))
                                            }
                                        }
                                    }
                                    for recv in step.recv {
                                        let inbox = match s5b_inbox_dir() {
                                            Ok(dir) => dir,
                                            Err(e) => {
                                                let id = recv.iq_id.clone();
                                                let _ = cmd_tx.send(XmppCommand::SendStanza(
                                                    s5b_reject_stanza(
                                                        id,
                                                        "internal-server-error",
                                                        Some(recv.from.clone()),
                                                    ),
                                                ));
                                                let _ = event_tx.send(XmppEvent::FileTransfer(
                                                    FtEvent::S5bFailed {
                                                        sid: Some(recv.sid),
                                                        step: "recv".to_string(),
                                                        error: e,
                                                    },
                                                ));
                                                continue;
                                            }
                                        };
                                        // Резервация sid на время CONNECT:
                                        // дубль оферты, пришедший, пока мы
                                        // сидим в сокете, должен быть отбит,
                                        // а не принят второй раз. Снимает её
                                        // сам responder (`s5b_session_drop`).
                                        let _ = s5b_session_register(&recv.sid);
                                        let cap = if upload_config.max_size == 0 {
                                            u64::MAX
                                        } else {
                                            upload_config.max_size
                                        };
                                        tokio::spawn(s5b_run_responder(
                                            recv,
                                            inbox,
                                            cap,
                                            cmd_tx.clone(),
                                            event_tx.clone(),
                                        ));
                                    }
                                    if discovered && !ft_state.s5b_queue.is_empty() {
                                        let queued: Vec<_> =
                                            std::mem::take(&mut ft_state.s5b_queue);
                                        for (peer, filename, data) in queued {
                                            s5b_start_offer(
                                                client, ft_state, event_tx, &cmd_tx, &peer,
                                                filename, data,
                                            )
                                            .await;
                                        }
                                    }
                                    return true;
                                }
                            }

                            // Ростер: ответ на наш запрос или push-обновление

                            let roster_items = match &other {
                                Iq::Result { payload: Some(el), .. }
                                    if el.is("query", ns::ROSTER) =>
                                {
                                    Some((parse_roster_query(el), Vec::new()))
                                }
                                Iq::Set { id, payload: el, from, .. }
                                    if el.is("query", ns::ROSTER) =>
                                {
                                    // §2.1.6 п. 2: пуш от чужой сущности данные
                                    // о ростере не меняет. Ответ на него — уже
                                    // забота общей ветки неотвеченных `set`:
                                    // service-unavailable, а не молчание.
                                    let push_from =
                                        from.as_ref().map(|j| j.to_string());
                                    if !roster_push_authorized(
                                        push_from.as_deref(),
                                        local_jid,
                                    ) {
                                        tracing::warn!(
                                            "roster push from {push_from:?} ignored: not our own bare JID"
                                        );
                                        None
                                    } else {
                                        // Свой пуш подтверждаем до разбора:
                                        // молчание сервер читает как
                                        // недоставленную станцию.
                                        let target = from
                                            .as_ref()
                                            .cloned()
                                            .unwrap_or_else(default_jid);
                                        if let Err(e) = client
                                            .send_stanza(roster_push_ack(
                                                target,
                                                id.clone(),
                                            ))
                                            .await
                                        {
                                            tracing::error!(
                                                "Failed to ack roster push {id}: {e}"
                                            );
                                        }
                                        Some(parse_roster_push(el))
                                    }
                                }
                                _ => None,
                            };

                            match roster_items {
                                Some((items, removed)) => {
                                    // Пустой ответ — тоже ответ: TUI по нему
                                    // узнаёт, что ростер дошёл (см.
                                    // `App::roster_ready`), и иначе аккаунт
                                    // без контактов никогда бы его не дождался.
                                    let _ = event_tx
                                        .send(XmppEvent::Roster { items });
                                    for jid in removed {
                                        let _ = event_tx.send(
                                            XmppEvent::RosterItemRemoved { jid },
                                        );
                                    }
                                }
                                None => {
                                    // До сюда доживают только `set`-ы, которые
                                    // мы не разобрали (наши `result`/`error`
                                    // уходят в TUI молча). RFC 6120 §8.2.3 п. 3
                                    // требует ответ на каждый `get`/`set`:
                                    // молчаливый клиент для отправителя
                                    // неотличим от оборванного соединения.
                                    // Сюда же попадает и чужой roster push —
                                    // §2.1.6 разрешает на него и не отвечать,
                                    // но единый отказ честнее, чем два разных
                                    // поведения для «не приняли».
                                    if let Some(refusal) = iq_refusal(&other) {
                                        if let Err(e) =
                                            client.send_stanza(refusal).await
                                        {
                                            tracing::error!(
                                                "Failed to refuse an IQ set: {e}"
                                            );
                                        }
                                    }
                                    let _ = event_tx.send(XmppEvent::Iq(other));
                                }
                            }
                        }
                    }
                }
            }
            true
        }
        Event::Disconnected(err) => {
            let reason = format!("{err}");
            tracing::warn!("Disconnected: {reason}");
            let _ = event_tx.send(XmppEvent::Disconnected(reason));
            let _ = event_tx.send(XmppEvent::SmStatus { active: false, resumed: false });
            let _ = event_tx.send(XmppEvent::OxStatus { active: false, fingerprint: None });
            false
        }
    }
}

/// Извлечь настроение из payload-элементов сообщения (XEP-0107, legacy-форма:
/// `<mood>` приложен к каждому чату).
/// Возвращает `Some((MoodVariant, optional_text))` если найден `<mood>` с MoodEnum-дочерним элементом.
/// Пустой `<mood/>` (сброс) возвращает `None` — TUI может очистить отображение при следующем событии.
fn extract_mood(msg: &Message) -> Option<(MoodVariant, Option<String>)> {
    msg.payloads.iter().find_map(mood_from_element)
}

/// Разобрать содержимое `<mood xmlns='http://jabber.org/protocol/mood'>`:
/// дочерний MoodEnum и опциональный `<text/>`. Общая разборка для legacy-
/// формы ([`extract_mood`]) и PEP-уведомления ([`extract_pep_mood`]).
fn mood_from_element(payload: &minidom::Element) -> Option<(MoodVariant, Option<String>)> {
    if !payload.is("mood", ns::MOOD) {
        return None;
    }
    // <mood> — может быть пустым (сброс) или содержать MoodEnum + опц. <text>
    let mut mood_variant: Option<MoodVariant> = None;
    let mut mood_text: Option<String> = None;

    for child in payload.children() {
        // Попробовать распарсить как MoodEnum
        if let Ok(mood) = MoodVariant::try_from(child.clone()) {
            mood_variant = Some(mood);
        } else if child.is("text", ns::MOOD) {
            if let Ok(t) = MoodText::try_from(child.clone()) {
                mood_text = Some(t.0);
            }
        }
    }

    // Если есть variant — возвращаем, иначе пустой <mood/> игнорируем
    mood_variant.map(|m| (m, mood_text))
}

/// Настроение (XEP-0107) в PEP-уведомлении: `<message type='headline'>` с
/// pubsub-событием на узел mood — так его рассылают реальные клиенты
/// (Gajim, Movim). Внутри — тот же `<mood>`, что и в legacy-форме.
/// Разбор сырыми элементами, не через `pubsub::Event`: узел mood неперсистентный,
/// его payload лежит в `<items/>` напрямую, без обёртки `<item/>`.
fn extract_pep_mood(msg: &Message) -> Option<(MoodVariant, Option<String>)> {
    for payload in &msg.payloads {
        if !payload.is("event", ns::PUBSUB_EVENT) {
            continue;
        }
        for items in payload.children() {
            if !items.is("items", ns::PUBSUB_EVENT)
                || items.attr("node") != Some(ns::MOOD)
            {
                continue;
            }
            for inner in items.children() {
                // Персистентные узлы оборачивают payload в `<item/>`.
                if let Some(mood) = mood_from_element(inner) {
                    return Some(mood);
                }
                if inner.is("item", ns::PUBSUB_EVENT) {
                    for wrapped in inner.children() {
                        if let Some(mood) = mood_from_element(wrapped) {
                            return Some(mood);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Построить `<mood>`-элемент (XEP-0107) для включения в исходящее сообщение.
fn build_mood_element(mood: &MoodVariant, text: &Option<String>) -> minidom::Element {
    let mut mood_elem = minidom::Element::bare("mood", ns::MOOD);
    mood_elem.append_child(mood.clone().into());
    if let Some(t) = text {
        if !t.is_empty() {
            let text_elem: minidom::Element = MoodText(t.clone()).into();
            mood_elem.append_child(text_elem);
        }
    }
    mood_elem
}

/// Станция исходящего тела: адресат, `@id`, `<body/>`, запрос рекордов
/// (XEP-0184; только 1-на-1, см. [`should_answer_receipt`]), OX-подпись
/// (XEP-0373) и настроение (XEP-0107).
///
/// Тип станции следует за разговором. Комната обязана видеть
/// `type='groupchat'` (XEP-0045 §7.4): станция `type='chat'`, приехавшая на
/// голый JID комнаты, это личное сообщение самой комнате, и ретранслировать
/// её некому. Личный чат — `type='chat'` (RFC 6121 §5.1), его и даёт
/// `Message::new`.
///
/// Станза получает собственный `@id` ([`next_message_id`]): это единственный
/// ключ, который есть у моего сообщения ещё до того, как сервер его
/// заклеймит, и он переживает и carbon (`<sent/>` пересылает станцию как
/// есть), и архив — без него моя же реплика, вернувшаяся из MAM, была бы для
/// истории новым сообщением. `<origin-id/>` наружу мы не добавляем: по
/// XEP-0359 §2.2 его ставит отправитель, когда сам генерирует идентификатор
/// станции (и именно поэтому у него нет атрибута `by`), а [`message_ids`]
/// читает все три ключа — `@id`, `<origin-id>`,
/// `<stanza-id>` — какой из них сервер соизволит оставить.
fn body_message(to: &Jid, body: &str, current_mood: &Option<(MoodVariant, Option<String>)>, ox_sig: Option<&[u8]>, groupchat: bool, pregenerated_id: Option<String>) -> (Message, String) {
    let mut msg = if groupchat {
        Message::groupchat(Some(to.clone()))
    } else {
        Message::new(Some(to.clone()))
    };
    let id = pregenerated_id.unwrap_or_else(next_message_id);
    msg.id = Some(Id(id.clone()));
    msg.bodies.insert(Lang::default(), body.to_string());
    // Подтверждение доставки просим только в 1-на-1. XEP-0184 §5.3 не
    // рекомендует `<request/>` в `type='groupchat'`: ack приходит по одному от
    // каждого участника, так что реплика в комнате на N человек стоит N лишних
    // станций. Комната ещё и возвращает мою же станцию как есть, поэтому
    // улетевший в комнату запрос возвращался ко мне самому.
    if !groupchat {
        msg.payloads.push(minidom::Element::builder("request", "urn:xmpp:receipts").build());
    }
    if let Some(sig) = ox_sig {
        msg.payloads.push(build_ox_element(sig));
    }
    if let Some((mood, text)) = current_mood {
        msg.payloads.push(build_mood_element(mood, text));
    }
    (msg, id)
}

/// Решение о судьбе тела исходящей станции — чистая функция: режим из конфига
/// × наличие ключа, без соединения и ключей на диске. Ветка в cmd-цикле
/// обязана остаться тонкой, а проверять здесь есть чего: тихий plaintext там,
/// где человек просил `always`, — ровно та ложь, ради которой `always` и
/// включают.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OxSendPlan {
    /// Как до шифрования: `<body/>` текстом, рядом detached-подпись.
    Sign,
    /// `<body/>` — заглушка, а в `<openpgp/>` лежит signcrypt-блоб.
    Encrypt,
    /// Текст ушёл открытым: ключа нет, режим `auto` (предупредить 1×/контакт).
    Plaintext,
    /// Не отправлять вовсе: `always`, а шифровать не на что.
    Refused,
}

fn ox_encrypt_plan(
    mode: OxEncryptMode,
    groupchat: bool,
    can_encrypt: bool,
    key_pending: bool,
) -> OxSendPlan {
    // Комната — не адресат: ключ у каждого участника свой, а ключа у
    // `room@conf` не бывает в принципе. В MUC остаётся только подпись.
    if groupchat {
        return OxSendPlan::Sign;
    }
    // TOFU: отпечаток сменился — на старый шифровать нельзя (возможно, его
    // подменили), на новый тоже (не подтверждён). Открытый текст при
    // сменившемся ключе — не отступной вариант, а ровно тот даунгрейд, от
    // которого TOFU и защищает. `off` шифрования не касается вовсе.
    if key_pending && mode != OxEncryptMode::Off {
        return OxSendPlan::Refused;
    }
    match mode {
        OxEncryptMode::Off => OxSendPlan::Sign,
        OxEncryptMode::Auto if can_encrypt => OxSendPlan::Encrypt,
        OxEncryptMode::Auto => OxSendPlan::Plaintext,
        OxEncryptMode::Always if can_encrypt => OxSendPlan::Encrypt,
        OxEncryptMode::Always => OxSendPlan::Refused,
    }
}

/// Отправить тело: 1-на-1 или в комнату — см. [`body_message`].
/// Если `current_mood` установлен — добавляет `<mood>`-элемент (XEP-0107).
/// OpenPGP (XEP-0373): при активном менеджере тело подписывается, а режим
/// `encrypt` решает, уйдёт ли оно ещё и зашифрованным — см. [`ox_encrypt_plan`].
///
/// `Ok((id, plan))` — станция отправлена (`id` `None` при сбое отправки);
/// план нужен вызывающему для предупреждений TUI. `Err(reason)` — станция НЕ
/// отправлена политикой (`always` без ключа) или сорвалось шифрование.
/// Откатом к plaintext это не является: `always` оплачивается отказом, а не
/// утечкой, а полушифрование, включающееся урывками когда rPGP не в духе, —
/// худший из возможных режимов.
async fn send_message(client: &mut Client, to: &Jid, body: &str, current_mood: &Option<(MoodVariant, Option<String>)>, ox_state: &OxState, groupchat: bool, pregenerated_id: Option<String>) -> Result<(Option<String>, OxSendPlan), String> {
    // Подпись и шифрование — единственная часть станции, требующая ключей;
    // собираем их здесь, чтобы [`body_message`] осталась чистой и проверяемой
    // без соединения.
    let armor = if groupchat {
        None
    } else {
        ox_state.key_cache.get(&to.to_bare())
    };
    let pending = ox_state.key_pending.contains(&to.to_bare());
    let mode = ox_state.effective_encrypt(&to.to_bare());
    let plan = ox_encrypt_plan(mode, groupchat, armor.is_some() && ox_state.is_active(), pending);
    let (wire_body, ox_payload): (&str, Option<Vec<u8>>) = match plan {
        OxSendPlan::Refused => {
            return Err(if pending && ox_state.encrypt != OxEncryptMode::Off {
                "отпечаток ключа собеседника изменился — до подтверждения не шифруем \
                 и не открываем (TOFU)"
                    .to_string()
            } else {
                "нет открытого ключа собеседника (encrypt = \"always\")".to_string()
            });
        }
        OxSendPlan::Encrypt => {
            let mgr = ox_state.manager_ref().expect("can_encrypt уже проверил менеджер");
            match mgr.encrypt(armor.expect("can_encrypt уже проверил ключ"), body) {
                Ok(blob) => (ENCRYPTED_STUB_BODY, Some(blob)),
                Err(e) => return Err(format!("не удалось зашифровать: {e}")),
            }
        }
        OxSendPlan::Sign | OxSendPlan::Plaintext => {
            let sig = match ox_state.manager_ref() {
                Some(mgr) => match mgr.sign(body.as_bytes()) {
                    Ok(sig) => Some(sig),
                    Err(_) => {
                        tracing::warn!("OX signing failed for message to {to}");
                        None
                    }
                },
                None => None,
            };
            (body, sig)
        }
    };
    let (msg, id) = body_message(to, wire_body, current_mood, ox_payload.as_deref(), groupchat, pregenerated_id);
    match client.send_stanza(msg.into()).await {
        Ok(_) => Ok((Some(id), plan)),
        Err(e) => {
            tracing::error!("send_stanza failed: {e}");
            // Станция не ушла, но политику мы не нарушили: это сбой
            // соединения, а не отказ шифрования.
            Ok((None, plan))
        }
    }
}

/// Станция чат-состояния (XEP-0085): standalone-`<message/>` без `<body/>`.
///
/// `groupchat` решает всё. §5.4 п.3 предписывает `type='chat'` в 1-на-1 и
/// `type='groupchat'` в многоточевой беседе, а §5.4 п.2 не рекомендует протокол
/// любым другим типам. Станция без атрибута — это `type='normal'`: получатель
/// волен не считать её уведомлением вообще. Для комнаты это решающе: XEP-0045
/// §7.4 и §17.2 п.1 прямо разрешают сервису «ignore messages that are improperly
/// typed, or reject them with a bad-request error», а §17.2 п.5 — не пропускать
/// через сервис и корректно типизированные чат-состояния: то есть «печатает…» из
/// комнаты уезжало в пустоту или в ошибку, адресованную мне.
///
/// `<body/>` тут нет намеренно: содержательное сообщение — не уведомление, и с
/// телом станция открыла бы у собеседника пустой пузырёк.
fn chat_state_message(to: &Jid, state: &str, groupchat: bool) -> Message {
    let mut msg = Message::new(Some(to.clone()));
    msg.type_ = if groupchat {
        xmpp_parsers::message::MessageType::Groupchat
    } else {
        xmpp_parsers::message::MessageType::Chat
    };
    msg.payloads.push(
        minidom::Element::builder(state, "http://jabber.org/protocol/chatstates").build(),
    );
    msg
}

/// Отправить chat state notification (XEP-0085).
async fn send_chat_state(client: &mut Client, to: &Jid, state: &str, groupchat: bool) {
    let msg = chat_state_message(to, state, groupchat);
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send chat state failed: {e}");
    }
}

/// Станция смены темы комнаты (XEP-0045 §8.1):
/// `<message to='room@conference' type='groupchat'><subject>…</subject></message>`.
///
/// `None` — комната не парсится как JID: станцию с кривым адресатом слать
/// бессмысленно, сервер ответит ошибкой, а пользователь не узнает почему.
///
/// `<body/>` тут намеренно нет: с телом станция выглядела бы как обычное
/// комнатное сообщение и разъехалась бы по буферу как реплика, а не как тема.
fn room_topic_message(room: &str, topic: &str) -> Option<Message> {
    let to = Jid::from_str(room).ok()?;
    let mut msg = Message::new(Some(to));
    msg.type_ = xmpp_parsers::message::MessageType::Groupchat;
    msg.subjects
        .insert(xmpp_parsers::message::Lang::default(), topic.to_string());
    Some(msg)
}

/// Отправить смену темы комнаты.
async fn send_room_topic(client: &mut Client, room: &str, topic: &str) {
    match room_topic_message(room, topic) {
        Some(msg) => {
            if let Err(e) = client.send_stanza(msg.into()).await {
                tracing::error!("send room topic failed: {e}");
            }
        }
        None => tracing::warn!("Room topic not sent: {room:?} is not a valid JID"),
    }
}

/// Тема комнаты из `<subject/>` (XEP-0045 §8.1).
///
/// Язык у темы бывает указан (`xml:lang`) — серверы, которые отдают тему только
/// с языком, не должны молча теряться, поэтому при отсутствии значения по
/// умолчанию берётся любая первая запись.
fn extract_room_topic(msg: &Message) -> Option<String> {
    msg.subjects
        .get(&xmpp_parsers::message::Lang::default())
        .or_else(|| msg.subjects.values().next())
        .cloned()
}

/// Тема в `groupchat`-станции — смена темы комнаты (XEP-0045 §8.1), а не
/// личное сообщение: `(комната, ник, тема)`, либо `None`, если станция не
/// комнатная.
///
/// Различает эти два случая только `type`: `<subject/>` без `<body/>` на
/// адресе `room@conf/ник` — объявление темы комнаты, а не послание от человека.
/// Личным сообщением тема бывает исключительно вне комнаты.
///
/// `addr` — адрес, из которого режут комнату и ник: на приёме это `from`, в
/// carbon-копии — `to` пересланной станции (её `from` — мой собственный JID).
fn room_topic_of(msg: &Message, addr: &Jid) -> Option<(String, String, String)> {
    if msg.type_ != xmpp_parsers::message::MessageType::Groupchat {
        return None;
    }
    let topic = extract_room_topic(msg)?;
    let (room, nick) = split_muc_from(addr);
    Some((room, nick, topic))
}

/// Доступность участника из `<show/>` (XEP-0045 §7.7) — словом протокола, а
/// не `Debug` перечисления: человек читает `dnd`, а не `Dnd`. `None` — станции
/// без `<show/>`, то есть обычная доступность.
fn presence_show_name(pres: &Presence) -> Option<&'static str> {
    pres.show.as_ref().map(|s| match s {
        PresenceShow::Away => "away",
        PresenceShow::Chat => "chat",
        PresenceShow::Dnd => "dnd",
        PresenceShow::Xa => "xa",
    })
}

/// Событие о присутствии участника из станса комнаты — всё, что клиент
/// извлекает из `<presence/>`: `muc#user` (XEP-0045 §7.2.2) и доступность
/// (XEP-0045 §7.7). `None` — станс не комнатной, его разбирает ростер.
fn room_presence_event(
    pres: &Presence,
    from: &Jid,
    joined: &HashSet<BareJid>,
) -> Option<XmppEvent> {
    let muc_item = extract_muc_item(pres);
    // MUC-присутствие опознаётся по нагрузке `muc#user` (или по тому, что мы
    // состоим в комнате-отправителе), а не по одному лишь наличию ресурса.
    if !presence_is_muc(from, muc_item.is_some(), joined)
        || pres.type_ == PresenceType::Error
    {
        return None;
    }
    let (room, nick) = split_muc_from(from);
    let (jid, affiliation, role) = muc_item.unwrap_or((None, None, None));
    Some(XmppEvent::RoomPresence {
        room,
        nick,
        available: pres.type_ == PresenceType::None,
        jid,
        affiliation,
        role,
        show: presence_show_name(pres).map(str::to_string),
    })
}

/// Ник из `item/@nick` нагрузки `muc#user` (XEP-0045 §7.6). Вне станции 303
/// атрибут встречается редко и ничего не значит, но читается он именно там:
/// сервис кладёт туда новое имя, под которым участник стоит теперь.
fn muc_item_nick(pres: &Presence) -> Option<String> {
    pres.payloads
        .iter()
        .find(|p| p.is("x", ns::MUC_USER))?
        .children()
        .find(|c| c.name() == "item")?
        .attr("nick")
        .map(str::to_string)
}

/// Переименование участника (XEP-0045 §7.6): `(комната, прежний ник, новый ник)`
/// из станции `unavailable` с кодом 303. Прежний ник — resource станции, новый
/// — `item/@nick`; без него переименовывать нечего, и станция остаётся уходом.
/// `availability` с кодом 303 переименованием не считается: прощаться не с чем.
fn occupant_rename(pres: &Presence, from: &Jid) -> Option<(String, String, String)> {
    if pres.type_ != PresenceType::Unavailable {
        return None;
    }
    if !muc_status_codes(pres).contains(&303) {
        return None;
    }
    let new_nick = muc_item_nick(pres)?;
    let (room, old_nick) = split_muc_from(from);
    if new_nick == old_nick {
        return None;
    }
    Some((room, old_nick, new_nick))
}

/// Что комнатная presence-станция сообщает о списке участников: событие
/// переименования (XEP-0045 §7.6) либо обычное присутствие. Порядок здесь и
/// есть весь смысл: пропустим станцию 303 обычным путём — `App` выбросит
/// участника из списка, а следующая availability вернёт его в конец, и у
/// человека поедут и порядок, и выделение.
fn room_presence_signal(
    pres: &Presence,
    from: &Jid,
    joined: &HashSet<BareJid>,
) -> Option<XmppEvent> {
    occupant_rename(pres, from)
        .map(|(room, old_nick, new_nick)| XmppEvent::RoomOccupantRenamed {
            room,
            old_nick,
            new_nick,
        })
        .or_else(|| room_presence_event(pres, from, joined))
}

/// Нагрузка `muc#user` в presence'е (XEP-0045 §7.2.2): `jid`/`affiliation`/`role`
/// из `<item/>`. `None` — нагрузки нет, значит станз к комнате не относится.
/// `<item/>` может отсутствовать (например, одни `<status code=…/>`) — тогда
/// поля `None`, а присутствие всё равно MUC.
///
/// Атрибуты читаются сырьём, а не через `MucUser::try_from`: типизированный
/// парсер роняет весь элемент, если `item/@jid` не является валидным полным JID
/// (сервера шлют и голый JID, и вообще мусор), — то есть теряет и `affiliation`,
/// который в этом случае как раз и нужен.
fn extract_muc_item(
    pres: &Presence,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    for payload in &pres.payloads {
        if !payload.is("x", ns::MUC_USER) {
            continue;
        }
        for child in payload.children() {
            if child.name() == "item" {
                return Some((
                    child.attr("jid").map(str::to_string),
                    child.attr("affiliation").map(str::to_string),
                    child.attr("role").map(str::to_string),
                ));
            }
        }
        return Some((None, None, None));
    }
    None
}

/// Коды `<status code='…»/>` из нагрузки `muc#user` (XEP-0045 §7.2.2). В одной
/// станции их бывает несколько, а нечитаемый код — не повод выбрасывать
/// остальные: он просто не попадает в список.
fn muc_status_codes(pres: &Presence) -> Vec<u16> {
    let mut codes = Vec::new();
    for payload in &pres.payloads {
        if !payload.is("x", ns::MUC_USER) {
            continue;
        }
        for child in payload.children() {
            if child.name() == "status" {
                if let Some(code) = child.attr("code").and_then(|c| c.parse::<u16>().ok()) {
                    codes.push(code);
                }
            }
        }
    }
    codes
}

/// Ник, которым сервер представил **нас** в комнате: self-presence с кодом 110
/// (XEP-0045 §7.2.2) — единственная станция, адресованная нам и говорящая
/// «этот occupant — ты». Код 110 приходит и вместе с 210, когда сервис сам
/// поправил ник (`OldHag` → `oldhag`), — потому имя берётся из resource
/// приехавшей станции, а не из того, о чём мы просили.
///
/// `unavailable` с 303 и 110 (XEP-0045 §7.6) здесь сознательно не проходит:
/// её resource — имя, под которым нас больше нет, и публиковать его значило бы
/// откатить ник назад ровно в миг, когда сервер его меняет. Новый ник придёт
/// отдельной availability-станцией.
///
/// `None` — станция не наша: чужое присутствие, уход, ошибка.
fn own_nick_event(pres: &Presence, from: &Jid) -> Option<XmppEvent> {
    if pres.type_ != PresenceType::None || from.resource().is_none() {
        return None;
    }
    if !muc_status_codes(pres).contains(&110) {
        return None;
    }
    let (room, nick) = split_muc_from(from);
    Some(XmppEvent::RoomNick { room, nick })
}

/// Условие отказа и серверное пояснение из `<error/>` общей формы
/// (RFC 6120 §8.3.2). Разбор — сырая нагрузка, а не типизированный
/// `StanzaError`: `xmpp-parsers` выбрасывает элемент целиком на незнакомом
/// подэлементе, а нам важно имя любого условия — именно оно решает, повторять
/// попытку или нет.
fn stanza_error_details(payloads: &[minidom::Element]) -> (Option<String>, String) {
    const STANZA_NS: &str = "urn:ietf:params:xml:ns:xmpp-stanzas";
    let Some(err) = payloads.iter().find(|el| el.name() == "error") else {
        return (None, String::new());
    };
    let condition = err
        .children()
        .find(|c| c.ns() == STANZA_NS && c.name() != "text")
        .map(|c| c.name().to_string());
    let note = err
        .children()
        .find(|c| c.name() == "text")
        .map(|c| c.text().trim().to_string())
        .unwrap_or_default();
    (condition, note)
}

/// Отклонённый сервером ник в комнате — всё, что клиент вынимает из
/// отказа (XEP-0045 §7.6).
#[derive(Debug)]
struct NickRefusal {
    room: String,
    /// Отвергнутое имя: отказ приходит от нашего occupant JID (пример 52),
    /// поэтому resource станции и есть то, что мы просили.
    nick: String,
    /// Условия отказа (`conflict`, `not-acceptable`, …) — по нему решаем,
    /// есть ли смысл пробовать другое имя.
    condition: String,
    /// То же плюс `<text/>` от сервера — для человека.
    reason: String,
}

/// Отказ принять наш ник в комнате. `None` — станция не комнатная, не ошибка,
/// или комната нам не знакома: её разбирает общий путь presence.
fn refused_nick_event(
    pres: &Presence,
    from: &Jid,
    joined: &HashSet<BareJid>,
) -> Option<NickRefusal> {
    if pres.type_ != PresenceType::Error || !presence_is_muc(from, false, joined) {
        return None;
    }
    let (room, nick) = split_muc_from(from);
    let (condition, note) = stanza_error_details(&pres.payloads);
    let condition = condition.unwrap_or_else(|| "unknown error".to_string());
    let reason = if note.is_empty() {
        condition.clone()
    } else {
        format!("{condition}: {note}")
    };
    Some(NickRefusal {
        room,
        nick,
        condition,
        reason,
    })
}

/// Сколько автоповторов отправляем, когда сервис отвечает `conflict`
/// (XEP-0045 §7.6). Потолок обязателен: сервер, где занято полдесятка
/// соседних имён, не должен получать от клиента бесконечный перебор.
const NICK_RETRY_LIMIT: u32 = 5;

/// Состояние ника в комнате для воркера соединения: одна запись на комнату,
/// живёт столько же, сколько само соединение (счётчик попыток переживает
/// реконнект — бессмысленно).
#[derive(Debug, Default, Clone)]
struct NickState {
    /// Сервер подтвердил наше присутствие кодом 110: повторять надо смену ника
    /// (§7.6), а не вход (§7.2.1).
    entered: bool,
    /// Имя, с которого началась лестница: суффикс лепится к нему, а не к
    /// отвергнутому станцией имени, иначе `sss2` породило бы `sss22`.
    base: String,
    /// Сколько попыток уже отправлено.
    sent: u32,
}

/// Чем ответить на отказ сервиса принять ник (XEP-0045 §7.6):
/// `Some((имя, rejoin))` — послать станцию на `имя`, где `rejoin` означает
/// «заново войти» (нас в комнате нет), а не «сменить ник». `None` — пробовать
/// нечего: причина не `conflict` или попытки кончились.
fn next_nick_attempt(
    states: &mut std::collections::HashMap<BareJid, NickState>,
    room: &BareJid,
    refused: &str,
    condition: &str,
) -> Option<(String, bool)> {
    let state = states.entry(room.clone()).or_default();
    if condition != "conflict" {
        // `not-acceptable` предписывает ник аффилиацией, `forbidden` запрещает
        // вход вовсе: любое другое имя сервис отвергнет так же.
        state.sent = 0;
        return None;
    }
    let expected = if state.sent == 0 {
        state.base.clone()
    } else {
        format!("{}{}", state.base, state.sent + 1)
    };
    if refused != state.base && refused != expected {
        // Лестница устарела: счётчик пережил удачный вход и `/nick`, а
        // отклонили имя, к нашей лестнице не относящееся.
        state.base = refused.to_string();
        state.sent = 0;
    }
    if state.sent >= NICK_RETRY_LIMIT {
        return None;
    }
    state.sent += 1;
    Some((format!("{}{}", state.base, state.sent + 1), !state.entered))
}

/// Автоповтор отвергнутого ника (XEP-0045 §7.6): та же станция, что при
/// обычном входе или смене ника, только с именем из лестницы. Проигравшую
/// отправку молча глотать нельзя — у человека в буфере комнаты уже висит
/// обещание «retrying as …».
async fn retry_nick(
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    room: &str,
    nick: &str,
    rejoin: bool,
) {
    let fail = |e: String| {
        let _ = event_tx.send(XmppEvent::Error(format!(
            "Cannot retry nick '{nick}' in '{room}': {e}"
        )));
    };
    let to = match Jid::from_str(&format!("{room}/{nick}")) {
        Ok(to) => to,
        Err(e) => {
            tracing::warn!("Nick retry rejected '{room}/{nick}': {e}");
            return fail(e.to_string());
        }
    };
    let pres = if rejoin {
        muc_join_presence(to)
    } else {
        nick_change_presence(to)
    };
    if let Err(e) = client.send_stanza(pres.into()).await {
        tracing::warn!("Nick retry failed in {room}: {e}");
        fail(e.to_string());
    } else {
        tracing::info!(
            "Nick retry in {room}: {nick} ({})",
            if rejoin { "re-enter" } else { "nick change" }
        );
    }
}

/// Отправить одну MAM-страницу на провод: общий финал команды из приложения и
/// продолжения, которое соединение выбрало само (П.20). Границы интервала в
/// запрос уходят в RFC 3339, а в команде лежат Unix-секундами — форматирование
/// живёт здесь, чтобы обе ветки писали границу одинаково и в лог, и в станцию.
///
/// Возвращает `false`, если станция не ушла: обход на висячем запросе
/// продолжать нельзя — `<fin/>` на него не приедет никогда.
#[allow(clippy::too_many_arguments)]
async fn send_mam_page(
    client: &mut Client,
    mam_targets: &mut std::collections::HashMap<String, Jid>,
    server: &BareJid,
    to: &Jid,
    max: u32,
    start: Option<i64>,
    end: Option<i64>,
    groupchat: bool,
    no_with_filter: bool,
    rsm_before: Option<&str>,
    rsm_after: Option<&str>,
) -> bool {
    fn rfc3339(ts: i64) -> Option<String> {
        time::OffsetDateTime::from_unix_timestamp(ts).ok()
            .and_then(|d| d.format(&time::format_description::well_known::Rfc3339).ok())
    }
    // `/history` без `end` (пустой буфер): приложение не ставит `start` — иначе
    // граница совпадёт с начальной MAM-выгрузкой (Event::Online), и все станзы
    // будут отсеяны дедупликацией по stanza-id. Без дат сервер вернёт `max`
    // последних — среди них окажутся и те, что вне окна начальной выгрузки.
    let start_str = start.and_then(rfc3339);
    tracing::info!(
        "REQUEST_MAM: to={to} max={max} start={start_str:?} end={end:?} end_rfc3339={} groupchat={groupchat} rsm_after={rsm_after:?}",
        end.and_then(rfc3339).unwrap_or_default()
    );
    // Голый JID разобран ещё на входе в `run` (там `?`, а не паника). Вторичный
    // parse оставлял `.expect` внутри цикла станций — взведённый пистолет, а с
    // F9 надзор отстреливает по нему все 5 попыток бюджета.
    if let Err(e) = request_mam_for_jid(
        client, to, start_str.as_deref(), max, end, groupchat,
        server, mam_targets, no_with_filter, rsm_before, rsm_after,
    ).await {
        tracing::warn!("MAM request for {to} failed: {e}");
        return false;
    }
    true
}

/// Продолжить MAM-обход, который ведёт соединение (П.20).
///
/// Единственная причина этому существованию — задержка между `<fin/>` и
/// следующей станцией: страница лежит на проводе 2–15 мс (замер 2026-12-26 на
/// localhost), а решение о продолжении раньше принимала GUI-петля, просыпаясь
/// от `poll(idle_ms)` — 220–500 мс на страницу. Здесь ответ на `<fin/>`
/// отправляется в той же итерации, что его получила.
///
/// Возвращает `true`, если обход жив и следующая страница ушла. На `Done`,
/// заевшем курсоре и несработавшей отправке обход снимается: висеть в реестре
/// он не должен — иначе следующий `StartMamWalk` того же адресата застал бы
/// старый автомат, а движок остался бы без продолжения.
#[allow(clippy::too_many_arguments)]
async fn step_mam_walk(
    client: &mut Client,
    walks: &mut std::collections::HashMap<String, (Jid, crate::mam::MamWalker)>,
    mam_targets: &mut std::collections::HashMap<String, Jid>,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    server: &BareJid,
    target: &Jid,
    complete: bool,
    rsm_after: Option<&str>,
    rsm_first: Option<&str>,
) -> bool {
    let key = target.to_bare().to_string();
    let Some((_, walker)) = walks.get_mut(&key) else {
        return false;
    };
    // Сегмент ДО шага: после `next_page`/`next_segment` автомат покажет уже
    // следующий, а движку нужен тот, чья страница доиграла — по нему он
    // доказывает пустоту интервала (Ш25).
    let finished = walker.current_segment();
    // Шаг будущего отчёта: по умолчанию «продолжения нет», ветки уточняют.
    let mut step = crate::mam::WireStep::Done;
    let mut progress = None;
    let next = if complete {
        walker.next_segment(target).map(|(cmd, message)| {
            step = crate::mam::WireStep::Segment;
            // Строка о новом сегменте принадлежит ленте: раньше её печатал
            // движок, вёдущий тот же ход. Теперь в ленту её отправит он же по
            // отчёту, а здесь остаётся след в журнале — на случай, если движка
            // у обхода нет вовсе (начальная выгрузка комнаты её не заводит).
            tracing::debug!("MAM walk {key}: {message}");
            progress = Some(message);
            cmd
        })
    } else {
        match walker.next_page(
            target,
            rsm_after.map(str::to_string),
            rsm_first.map(str::to_string),
        ) {
            crate::mam::WalkStep::Page(cmd) => {
                step = crate::mam::WireStep::Page;
                Some(*cmd)
            }
            crate::mam::WalkStep::Stuck { cursor } => {
                step = crate::mam::WireStep::Stuck;
                tracing::warn!(
                    "MAM walk {key}: сервер повторил курсор {cursor:?} — обход снят"
                );
                None
            }
            crate::mam::WalkStep::Done => None,
        }
    };
    // Автомат в состоянии после шага — его забирает движок, чтобы его сессионная
    // копия перестала быть копией. Клон обязан быть снят до `walks.remove`:
    // заимствование `walker` после remove живёт до последней его точки
    // использования, а точка эта здесь.
    let report = crate::mam::WireReport {
        step,
        finished,
        walker: Box::new(walker.clone()),
        progress,
    };
    let Some(XmppCommand::RequestMam {
        to: _, max, start, end, groupchat, no_with_filter, rsm_before, rsm_after,
    }) = next else {
        // Продолжения нет (или курсор заел): движок обязан узнать об этом из
        // первых рук, а не досчитать своим автоматом — иначе его вердикт
        // «прервана»/«загружен» снова повиснет на совпадении.
        let _ = event_tx.send(XmppEvent::MamWalkStepped {
            target: target.clone(),
            report: Box::new(report),
        });
        walks.remove(&key);
        return false;
    };
    let sent = send_mam_page(
        client, mam_targets, server, target,
        max, start, end, groupchat, no_with_filter,
        rsm_before.as_deref(), rsm_after.as_deref(),
    ).await;
    if sent {
        // Точка замера клеткой П.20: пауза между `MAM archive replay
        // finished` (это `<fin/>` на этом же месте) и этой строкой — и есть
        // цена продолжения обхода. До переноса автомата на провод тут стояла
        // пауза GUI-петли.
        tracing::debug!("MAM walk {key}: страница ушла следом за fin");
        let _ = event_tx.send(XmppEvent::MamWalkStepped {
            target: target.clone(),
            report: Box::new(report),
        });
    }
    if !sent {
        walks.remove(&key);
        // Молча бросить обход значило бы оставить сессию движка висеть
        // вечно: `has_session` закрыл бы любую повторную попытку.
        let _ = event_tx.send(XmppEvent::MamError {
            target: Some(target.clone()),
            reason: "следующая страница архива не ушла на провод".to_string(),
        });
    }
    sent
}

/// Запросить MAM-архив для конкретного адресата — комнаты, контакта или
/// участника комнаты.
///
/// **MUC MAM**: `groupchat = true` — IQ уходит на `target` (bare-JID комнаты;
/// §3.3 обязывает сервер отдавать её архив именно там), и отвечает станзами
/// этой комнаты. Вторым пакетом за ним уходит тот же запрос, обращённый к
/// своему серверу с `with=<комната>` — локальная копия архива (см.
/// `should_ask_local_copy`); её финиш и отказ в приложение не поднимаются.
///
/// **Личный архив**: `groupchat = false` — IQ уходит на bare-JID самого
/// пользователя (`server` — тот же §3.3), а `target` указывает в
/// `<field var='with'>` (§4.1), фильтруя разговор с конкретным контактом.
///
/// `start` — нижняя граница даты (RFC 3339); `None` — без нижней границы.
/// `end` — Unix-метка верхней границы; `None` — до «сейчас».
/// `max` — RSM paging, 0 = без лимита.
/// `rsm_after` — UID станции для пагинации вперёд (XEP-0059). Если задан,
/// остальные RSM-флаги игнорируются (rsm_before несовместим с after).
/// `mam_targets` — карта IQ id → целевой JID для корреляции финиша.
async fn request_mam_for_jid(
    client: &mut Client,
    target: &Jid,
    start: Option<&str>,
    max: u32,
    end: Option<i64>,
    groupchat: bool,
    server: &BareJid,
    mam_targets: &mut std::collections::HashMap<String, Jid>,
    no_with_filter: bool,
    rsm_before: Option<&str>,
    rsm_after: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let id = format!("mam-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let query_xml = mam_query_xml(&MamQuery {
        target,
        start,
        end,
        max,
        groupchat,
        no_with_filter,
        rsm_before,
        rsm_after,
        // queryid = id самого IQ: уникальный уже потому, что уникален запрос, и
        // корреляция финиша (mam_targets) остаётся по нему же. Сервер обязан
        // повторить его в каждом `<result/>` (XEP-0313 §4.2).
        queryid: Some(&id),
    });
    let query: minidom::Element = query_xml.parse()
        .map_err(|e: minidom::error::Error| format!("MAM query parse error: {e}"))?;
    tracing::debug!("MAM query XML: {query_xml}");
    mam_targets.insert(id.clone(), target.clone());
    // MUC MAM → IQ на комнату; личный архив → IQ на свой сервер
    let to = mam_query_to(groupchat, target, server);
    let header = IqHeader {
        from: None,
        to: Some(to),
        id: id.clone(),
    };
    let iq = Iq::assemble(header, IqPayload::Set(query));
    client.send_stanza(iq.into()).await?;
    tracing::info!("MAM query sent for {target} (groupchat={groupchat}, start={start:?}, end={end:?})");

    // Комнатный архив существует только если на самой комнате включён
    // `mod_mam_muc`; в s2s-комнате с молчаливым модулем история нередко лежит
    // в ЛИЧНОМ архиве нашего сервера — он копирует пропущенный к нам трафик.
    // Поэтому вслед за комнатным IQ уходит второй: на свой сервер, с
    // `with=<комната>` и тем же окном (см. `should_ask_local_copy`).
    //
    // Это добавка, а не второй обход: его `<fin/>` в приложение не уходит, и
    // движок его не увидит. Иначе пустой ответ личного архива завершил бы
    // сессию комнатного и поставил метку пустоты ровно там, где комната как раз
    // молчит. В `mam_targets` id всё же попадает — не для корреляции финиша, а
    // ради scope-проверки строк: сервер, проигнорировавший `with=<комната>`, не
    // должен раскладывать чужие разговоры по чужим вкладкам.
    if should_ask_local_copy(groupchat, rsm_before, rsm_after) {
        let aux_id = format!(
            "mamloc-{}",
            PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        mam_targets.insert(aux_id.clone(), target.clone());
        let aux_xml = mam_query_xml(&MamQuery {
            target,
            start,
            end,
            max,
            // Личный архив: без `with` сервер принёс бы всю переписку за окно.
            groupchat: false,
            no_with_filter: false,
            rsm_before,
            rsm_after: None,
            queryid: Some(&aux_id),
        });
        match aux_xml.parse::<minidom::Element>() {
            Ok(payload) => {
                let aux_iq = Iq::assemble(
                    IqHeader {
                        from: None,
                        to: Some(mam_query_to(false, target, server)),
                        id: aux_id.clone(),
                    },
                    IqPayload::Set(payload),
                );
                match client.send_stanza(aux_iq.into()).await {
                    Ok(_) => tracing::info!(
                        "MAM: копия архива {target} запрошена у своего сервера ({aux_id})"
                    ),
                    Err(e) => {
                        tracing::debug!("копия архива {target} не запрошена: {e}")
                    }
                }
            }
            Err(e) => tracing::debug!("MAM local-copy parse error: {e}"),
        }
    }
    Ok(())
}

/// Идентификаторы станции для дедупликации (XEP-0359).
///
/// Собираем всё, чем станза называет себя: собственный `@id`, `<origin-id>`
/// (именно он переезжает в архив вместе со станзой) и `<stanza-id>`, которым
/// её заклеймил сервер. Повторная выкладка архива и carbon-копия живого
/// сообщения дают совпадение по одному из них.
fn message_ids(msg: &Message) -> Vec<(String, IdKind)> {
    let mut ids: Vec<(String, IdKind)> = Vec::new();
    if let Some(id) = msg.id.as_ref().map(|id| id.0.as_str()) {
        push_id(&mut ids, id, IdKind::Origin);
    }
    for el in &msg.payloads {
        let kind = if el.is("origin-id", ns::SID) {
            IdKind::Origin
        } else if el.is("stanza-id", ns::SID) {
            IdKind::Stanza
        } else {
            continue;
        };
        if let Some(value) = el.attr("id") {
            push_id(&mut ids, value, kind);
        }
    }
    ids
}

/// Занести идентификатор станции, не плодя дублей: `@id` и `<origin-id>`
/// почти всегда одно и то же значение, а сорта у них разные.
fn push_id(ids: &mut Vec<(String, IdKind)>, value: &str, kind: IdKind) {
    let value = value.trim();
    if value.is_empty() || ids.iter().any(|(v, _)| v == value) {
        return;
    }
    ids.push((value.to_string(), kind));
}

/// Показывать ли живую комнатную реплику.
///
/// Комната обязана вернуть сообщение самому автору (XEP-0045 §7.4), а
/// `send_to_target` уже нарисовал локальное эхо в момент отправки — вторая
/// копия удвоила бы строку. Опознаём её по `@id`: исходящее
/// сообщение пишется в историю всегда, независимо от `log_muc` (флаг режет
/// только чужие комнатные строки), значит, выданный при отправке id уже лежит
/// в `message_ids`. Собственные id несут pid (`next_message_id`), поэтому
/// чужая станза на тот же ключ попасть не может; станция без id ни с чем не
/// сопоставима и показывается как обычно.
fn room_message_is_new(history: &Arc<Mutex<History>>, ids: &[(String, IdKind)]) -> bool {
    if ids.is_empty() {
        return true;
    }
    let Some(store) = crate::history::lock_history(history) else {
        // База недоступна — как `StoreOutcome::Unknown`: решает вызывающий.
        return true;
    };
    !ids.iter().any(|(sid, _)| store.knows_id(sid).unwrap_or(false))
}

/// Чем закончилась попытка записать станзу в историю.
///
/// Нужно это не для отчётности, а для показа: TUI выводит строку только когда
/// станза действительно новая, иначе MAM-выкладка после рестарта вторично
/// прокрутила бы весь недавний разговор.
#[derive(Debug, PartialEq, Eq)]
enum StoreOutcome {
    /// Строки в базе не было.
    New,
    /// Такую станзу мы уже сохраняли — показывать нечего.
    Duplicate,
    /// Дедупликация не сработала и не могла: пустое тело, недоступная база,
    /// ошибка записи. Решает вызывающий (по умолчанию — показать).
    Unknown,
}

impl StoreOutcome {
    /// Показывать ли сообщение в TUI.
    fn show(&self) -> bool {
        !matches!(self, StoreOutcome::Duplicate)
    }
}

/// Единая точка записи сообщения в историю.
///
/// `timestamp = None` означает «сообщение происходит сейчас». Ключ разговора
/// нормализуется до голого JID (см. [`bare_key`]), автор — наоборот: в базу
/// уходит полный `from`, каким его принёс сервер, поскольку в голом адресе
/// комнаты ника участника нет ([`Author`]). Где автора не знают —
/// [`Author::UNKNOWN`].
#[allow(clippy::too_many_arguments)]
// Восьмой аргумент — ровно тот случай, который DEVELOPMENT.md §2.4 предсказал
// для этой функции («восьмой аргумент, например `nick` для MUC, уже потребует
// `#[allow]`»): координата строки не сжимается, а подписант к ней добавился.
fn store_message(
    history: &Arc<Mutex<History>>,
    local: &str,
    remote: &str,
    body: &str,
    direction: Direction,
    timestamp: Option<i64>,
    ids: &[(String, IdKind)],
    author: &Author,
) -> StoreOutcome {
    if body.is_empty() {
        return StoreOutcome::Unknown;
    }
    // В базу ложится текст, уже очищенный от управляющих знаков: строки отсюда
    // возвращаются в ленту при загрузке истории (`load_history_at_offset`),
    // минуя чистку на приёме, — знак, записанный как есть, приехал бы в
    // терминал вторым заходом (F3).
    let scrubbed = crate::scrub::scrub_inbound(body);
    // Кап F7 — вторая граница, и первая её не заменяет: MAM-дамп и станции от
    // чужих ресурсов того же контакта приходят сюда мимо `scrub_event`, а из
    // базы тем же путём возвращаются в ленту. Свой исходящий текст не режем:
    // его длина — наше решение, и человеку вправе перечитать своё.
    let capped;
    let body: &str = if matches!(direction, Direction::Incoming) {
        capped = crate::scrub::cap_inbound(&scrubbed, crate::scrub::MAX_INBOUND_BODY);
        &capped
    } else {
        &scrubbed
    };
    let now = now_unix();
    let local = bare_key(local);
    let remote = bare_key(remote);
    let keys: Vec<MessageId<'_>> = ids
        .iter()
        .map(|(value, kind)| MessageId::new(value, *kind))
        .collect();
    let stored = history
        .lock()
        .ok()
        .and_then(|h| {
            h.insert_with_ids_and_author(
                &local,
                &remote,
                body,
                direction,
                timestamp.unwrap_or(now),
                &keys,
                author,
            )
            .map_err(|e| {
                tracing::warn!("history insert failed: {e}");
                e
            })
            .ok()
        });
    match stored {
        Some(Some(_)) => {
            // Новое сообщение — инвалидируем кеш поиска
            if let Ok(mut cache) = SEARCH_CACHE.lock() {
                cache.invalidate();
            }
            StoreOutcome::New
        }
        Some(None) => {
            tracing::debug!("history: дубликат станзы пропущен ({remote})");
            StoreOutcome::Duplicate
        }
        None => StoreOutcome::Unknown,
    }
}



/// Извлечённое из MAM-обёртки сообщение.
///
/// MAM-архивные сообщения приходят как `<message>` с
/// `<result xmlns='urn:xmpp:mam:2'>` → `<forwarded xmlns='urn:xmpp:forward:0'>`
/// → `<message xmlns='jabber:client'>`.
struct Archived {
    /// Автор оригинальной станции.
    from: Jid,
    /// `type` оригинальной станции: `groupchat` в архиве выглядит как живьём.
    type_: xmpp_parsers::message::MessageType,
    /// Получатель. Для копии моего собственного сообщения это собеседник
    /// (`from`-то в архиве мой же JID).
    to: Option<Jid>,
    body: String,
    /// `<openpgp>` архивной станции (XEP-0373), уже вынутый из `<forwarded/>`:
    /// станса как такового у строки архива нет, а опоздать с контейнером —
    /// значит показать и сохранить base64 вместо текста.
    ox: Option<Vec<u8>>,
    /// Чем станза называет себя: её `@id`/`<origin-id>` плюс `<stanza-id>`
    /// обёртки `<forwarded>` — добавка к UID записи (XEP-0313 §4.2; сам UID —
    /// в `id` у `<result/>`).
    ids: Vec<(String, IdKind)>,
    /// Дата из `<delay>` (XEP-0203), а не «сейчас».
    stamp: Option<i64>,
    /// Оригинал помечен `<no-store/>` (XEP-0334) — подсказка переезжает в
    /// архив внутри `<forwarded/>`, и спрашивать сервера, почему она уцелела,
    /// бессмысленно: не сохранять — решение получателя.
    no_store: bool,
    /// `@queryid` обёртки `<result/>`. Сервер обязан повторить в каждом
    /// `<result/>` идентификатор того `<iq/>`, на который он отвечает
    /// (XEP-0313 §6.3), а у нас это id самого запроса — по нему и сверяется,
    /// чей именно разговор просили.
    queryid: Option<String>,
}

/// Реплика прилетела не из запрошенного разговора — возвращает адрес, который
/// просили.
///
/// `@queryid` обёртки `<result/>` — id того `<iq/>`, на который отвечает сервер
/// (XEP-0313 §6.3), а у нас это id самого запроса; `mam_targets` помнит, кого
/// по этому id просили. Расхождение значит, что запрос шёл без `with`-фильтра и
/// сервер принёс весь архив за интервал: такая строка не должна ни лечь в чужую
/// историю, ни поднять чужую вкладку. Сверяем только когда сверять есть с чем —
/// сервер, не вернувший `queryid`, не судим: тогда единственная защита это сам
/// фильтр в запросе.
fn archive_scope_violation(
    queryid: Option<&str>,
    peer: &str,
    mam_targets: &std::collections::HashMap<String, Jid>,
) -> Option<Jid> {
    queryid
        .and_then(|q| mam_targets.get(q))
        .filter(|t| bare_key(peer) != bare_key(&t.to_string()))
        .cloned()
}

/// Извлечь forwarded-сообщение из MAM-обёртки.
///
/// MAM-архивные сообщения приходят как `<message>` с
/// `<result xmlns='urn:xmpp:mam:2'>` → `<forwarded xmlns='urn:xmpp:forward:0'>`
/// → `<message xmlns='jabber:client'>`. Извлекаем from, type, to, body,
/// оригинальный timestamp из `<delay xmlns='urn:xmpp:delay' stamp='...'/>`
/// и идентификаторы станции (XEP-0359) для дедупликации.
fn extract_mam_forwarded(msg: &Message) -> Option<Archived> {
    tracing::trace!("extract_mam_forwarded: {} payloads", msg.payloads.len());
    for el in &msg.payloads {
        if el.is("result", "urn:xmpp:mam:2") {
            tracing::trace!("  found <result xmlns='urn:xmpp:mam:2'>");
            for child in el.children() {
                if child.is("forwarded", "urn:xmpp:forward:0") {
                    // Извлекаем delay timestamp (XEP-0203) до внутреннего сообщения
                    let stamp = child.children()
                        .find(|e| e.is("delay", "urn:xmpp:delay"))
                        .and_then(|e| e.attr("stamp"))
                        .and_then(parse_xep0082_stamp);

                    // Stanza-id (XEP-0359) рядом с <forwarded> — id записи в
                    // архиве: он одинаков при каждой выкладке, поэтому повторную
                    // выкладку того же архива удаётся распознать. Но обязателен
                    // не он, а `@id` обёртки `<result>` (XEP-0313 §4.2: «clients
                    // MUST NOT depend on» stanza-id), поэтому читаем оба — иначе
                    // сервер, кладущий ключ только в `@id`, выкладывает строки
                    // без ключа дедупликации, и повторная выгрузка удваивает ленту.
                    let mut ids: Vec<(String, IdKind)> = Vec::new();
                    if let Some(uid) = el.attr("id") {
                        push_id(&mut ids, uid, IdKind::Result);
                    }
                    if let Some(sid) = child.children()
                        .find(|e| e.is("stanza-id", ns::SID))
                        .and_then(|e| e.attr("id"))
                    {
                        push_id(&mut ids, sid, IdKind::Result);
                    }

                    for msg_el in child.children() {
                        if !msg_el.is("message", "jabber:client") {
                            continue;
                        }
                        // Строка архива без `from` битая: пропускаем её, а не всю
                        // выкладку (`?` прежде выходил из всей функции).
                        let Some(from) = msg_el
                            .attr("from")
                            .and_then(|s| Jid::from_str(s).ok())
                        else {
                            continue;
                        };
                        let to = msg_el.attr("to").and_then(|s| Jid::from_str(s).ok());
                        let msg_type = msg_el.attr("type")
                            .and_then(|s| s.parse::<xmpp_parsers::message::MessageType>().ok())
                            .unwrap_or(xmpp_parsers::message::MessageType::Normal);
                        let body = msg_el.children()
                            .find(|e| e.is("body", "jabber:client"))
                            .map(|e| e.text())
                            .unwrap_or_default();
                        // `@id` и `<origin-id>` пережили архивирование: по ним
                        // копия опознаётся как уже сохранённая при живой доставке.
                        if let Some(id) = msg_el.attr("id") {
                            push_id(&mut ids, id, IdKind::Origin);
                        }
                        for e in msg_el.children() {
                            if e.is("origin-id", ns::SID) {
                                if let Some(id) = e.attr("id") {
                                    push_id(&mut ids, id, IdKind::Origin);
                                }
                            }
                        }
                        tracing::debug!("MAM extracted: from={from} type={msg_type:?} body_len={} ids={}", body.len(), ids.len());
                        return Some(Archived {
                            from,
                            type_: msg_type,
                            to,
                            body,
                            ox: msg_el.children().find_map(ox_payload_from_element),
                            ids,
                            stamp,
                            no_store: stanza_no_store(msg_el),
                            queryid: el.attr("queryid").map(|s| s.to_string()),
                        });
                    }
                }
            }
        }
    }
    tracing::trace!("  no MAM payload found");
    None
}

#[cfg(test)]
mod mam_extract_tests {
    use super::*;

    /// Мерка, а не проверка: сколько поток тратит на разбор и распаковку
    /// одной комнатной выкладки, в масштабе длинного обхода (2008 станций).
    /// Нужна потому, что `next_event()` поллится из GUI-цикла: если эти
    /// миллисекунды сопоставимы с проводом, темп выгрузки режет клиент, а не
    /// сервер. Запуск явный: `cargo test --lib -- --ignored --nocapture bench`.
    ///
    /// Снятая мера (2026-12-26, debug-сборка): 2008 станций за 423 мс,
    /// 0,211 мс/станция — то есть разбор всех станций длинного обхода стоит
    /// меньше секунды и перекрывается серверной выдачей. Причём мера щедрая:
    /// здесь станция парсится из строки, а боевой путь получает уже
    /// разобранное дерево из `next_event()`, так что доля клиента ещё меньше.
    /// На этой мере решено, что дальше темп режет число round-trip'ов
    /// (потолок страницы у сервера), а не клиентский код.
    #[test]
    #[ignore = "мерка производительности, не проверка поведения"]
    fn bench_разбор_выкладки_на_длинном_обходе() {
        let stanza = "<result xmlns='urn:xmpp:mam:2' queryid='mam-4' id='0001-0002-0003'>\
                        <forwarded xmlns='urn:xmpp:forward:0'>\
                          <delay xmlns='urn:xmpp:delay' from='muc-mam@muc.localhost' \
                                 stamp='2026-12-20T07:31:44Z'/>\
                          <message xmlns='jabber:client' type='groupchat' \
                                   from='muc-mam@muc.localhost/Тестер' \
                                   to='tester@localhost/mamtest' id='msg-42'>\
                            <body>Станция стенда: комната, тридцать лет истории, \
                                  дыры от шести часов до двух лет — ровно та форма, \
                                  на которой ходит П.20.</body>\
                            <stanza-id xmlns='urn:xmpp:sid:0' by='muc-mam@muc.localhost' \
                                      id='0001-0002-0003'/>\
                            <origin-id xmlns='urn:xmpp:sid:0' id='msg-42'/>\
                          </message>\
                        </forwarded>\
                      </result>";
        let n = 2008;
        let started = std::time::Instant::now();
        let mut bodies = 0usize;
        for _ in 0..n {
            let mut msg = Message::new(Some(Jid::from_str("tester@localhost").unwrap()));
            msg.payloads.push(stanza.parse().expect("выкладка должна разбираться"));
            let archived = extract_mam_forwarded(&msg).expect("выкладка должна распаковаться");
            bodies += archived.body.len();
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "разбор_выкладки: {n} станций за {ms:.1} мс = {:.3} мс/станция, тел={bodies}",
            ms / n as f64
        );
    }

    /// Выкладка обязана нести `@queryid` своей обёртки: без него не видно,
    /// какой запрос принёс строку, а значит нечем отгородить чужой разговор.
    #[test]
    fn test_выкладка_несёт_queryid_своего_запроса() {
        let xml = "<result xmlns='urn:xmpp:mam:2' queryid='mam-7'>\
                     <forwarded xmlns='urn:xmpp:forward:0'>\
                       <delay xmlns='urn:xmpp:delay' stamp='2026-12-22T11:58:17Z'/>\
                       <message xmlns='jabber:client' from='peer@localhost/t' \
                                to='tester@localhost/x'>\
                         <body>раз</body>\
                       </message>\
                     </forwarded>\
                   </result>";
        let mut msg = Message::new(Some(Jid::from_str("tester@localhost").unwrap()));
        msg.payloads
            .push(xml.parse().expect("выкладка должна разбираться как XML"));
        let archived = extract_mam_forwarded(&msg).expect("выкладка должна распаковаться");
        assert_eq!(
            archived.queryid.as_deref(),
            Some("mam-7"),
            "`@queryid` обёртки — единственная ниточка, по которой видно, какой \
             запрос принёс эту строку (XEP-0313 §6.3)"
        );
    }

    /// Правило «чужая строка» целиком: сверка, ресурса и молчание сервера.
    #[test]
    fn test_чужая_архивная_строка_не_считается_своей() {
        let mut targets = std::collections::HashMap::new();
        targets.insert(
            "mam-7".to_string(),
            Jid::from_str("peer@localhost").expect("тестовый JID"),
        );
        let asked = |q: Option<&str>, peer: &str| {
            archive_scope_violation(q, peer, &targets).map(|j| j.to_string())
        };

        assert_eq!(
            asked(Some("mam-7"), "peer@localhost/t1"),
            None,
            "ресурса не делает реплику чужой: просили peer@localhost — он и есть"
        );
        assert_eq!(
            asked(Some("mam-7"), "stranger@localhost/t").as_deref(),
            Some("peer@localhost"),
            "прилетело от stranger@localhost при запрошенном peer@localhost — это \
             ответ на запрос без `with`, такая строка не должна ни сохраняться, \
             ни поднимать вкладку"
        );
        assert_eq!(
            asked(None, "stranger@localhost"),
            None,
            "сервер без `queryid` не судим: сравнивать не с чем, а выбросить \
             архив на голом подозрении легче лёгкого"
        );
        assert_eq!(
            asked(Some("mam-99"), "stranger@localhost").as_deref(),
            None,
            "неизвестный `queryid` — не чужой разговор, а запрос, о котором мы \
             уже забыли (`mam_targets` чищается по `<fin/>`)"
        );
    }
}

/// Итог попытки начать PEP-запрос ключей — чтобы вызывающий (команда/авто)
/// решил, озвучивать ли причину. `Started` — станция ушла, ответ догонит
/// `handle_xmpp_event` по id.
#[derive(Debug)]
enum OxFetchStart {
    Started,
    /// OX выключен или ключ аккаунта не готов — просить не с чем.
    Disabled,
    /// Этому контакту уже ушёл disco#items — второй выдал бы один ответ на
    /// два вопроса.
    Already,
    SendFailed(String),
}

/// Начать XEP-0373 §4 PEP-запрос: disco#items на bare JID контакта. Машину
/// ведёт `OxState` (id станции → стадия); здесь только станция на провод.
async fn begin_ox_fetch(
    client: &mut Client,
    ox_state: &mut OxState,
    to: &Jid,
) -> OxFetchStart {
    if !ox_state.enabled {
        return OxFetchStart::Disabled;
    }
    let contact = to.to_bare();
    let Some(id) = ox_state.begin_fetch(&contact) else {
        return OxFetchStart::Already;
    };
    let query =
        minidom::Element::builder("query", crate::xep_0363::NS_DISCO_ITEMS).build();
    let header = IqHeader { from: None, to: Some(to.clone()), id: id.clone() };
    let iq = Iq::assemble(header, IqPayload::Get(query));
    match client.send_stanza(iq.into()).await {
        Ok(_) => OxFetchStart::Started,
        Err(e) => {
            ox_state.cancel_fetch(&id);
            OxFetchStart::SendFailed(e.to_string())
        }
    }
}

/// BareJid → Jid адресата станции. Голый JID печатается и парсится обратно
/// всегда, но станция с пустым `to` ушла бы на собственный сервер — лучше
/// снять запрос, чем послать неведомо что.
fn bare_as_jid(bare: &BareJid) -> Option<Jid> {
    bare.to_string().parse::<Jid>().ok()
}

/// Исполнить шаг машины PEP-запроса (XEP-0373 §4): станцию — на провод,
/// ключи — в хранилище с TOFU, причину — человеку в статус-буфер.
async fn ox_fetch_exec(
    client: &mut Client,
    ox_state: &mut OxState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    step: OxFetchStep,
) {
    match step {
        OxFetchStep::Ask { id, to, payload } => {
            let Some(target) = bare_as_jid(&to) else {
                ox_state.cancel_fetch(&id);
                return;
            };
            let header = IqHeader { from: None, to: Some(target.clone()), id: id.clone() };
            let iq = Iq::assemble(header, IqPayload::Get(payload));
            if let Err(e) = client.send_stanza(iq.into()).await {
                // Непосланный запрос снимается: иначе контакт навсегда
                // останется «в полёте» и ключа дождётся уже никогда.
                ox_state.cancel_fetch(&id);
                tracing::warn!("OX: запрос ключей {to} не ушёл: {e}");
                let _ = event_tx.send(XmppEvent::OxKeysFetched {
                    jid: target,
                    fetched: 0,
                    detail: format!("запрос ключей не ушёл на провод: {e}"),
                });
            }
        }
        OxFetchStep::Keys { bare, keys } => {
            let Some(jid) = bare_as_jid(&bare) else { return };
            for (fpr, armored) in &keys {
                remember_ox_key(&jid, fpr, armored, ox_state, event_tx);
            }
            tracing::debug!("OX: fetch {bare} завершён, ключей — {}", keys.len());
            let _ = event_tx.send(XmppEvent::OxKeysFetched {
                jid,
                fetched: keys.len(),
                detail: String::new(),
            });
        }
        OxFetchStep::Failed { bare, reason } => {
            tracing::warn!("OX: запрос ключей {bare}: {reason}");
            if let Some(jid) = bare_as_jid(&bare) {
                let _ = event_tx.send(XmppEvent::OxKeysFetched {
                    jid,
                    fetched: 0,
                    detail: reason,
                });
            }
        }
    }
}

/// Опубликовать OX публичный ключ через PEP (XEP-0373 §4).
///
/// Публикует ключ в узел `urn:xmpp:openpgp:0:public-keys:{fingerprint}`.
async fn publish_ox_key(client: &mut Client, mgr: &OxManager) {
    let armored = match mgr.public_key_armored() {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("Cannot get OX public key: {e}");
            return;
        }
    };
    let fingerprint = match mgr.fingerprint() {
        Ok(f) => f,
        Err(e) => {
            tracing::error!("Cannot get OX fingerprint: {e}");
            return;
        }
    };
    publish_ox_key_into(client, &fingerprint, &armored).await;
}

/// Та же публикация, но для произвольного armor-ключа: `/ox republish`
/// ставит сохранённый (например, импортированный) ключ контакта в ЕГО
/// PEP-узел от нашего имени — так контакт становится виден всем, кто умеет
/// спрашивать ключи через PEP, даже если сам ничего не публикует.
async fn publish_ox_key_into(client: &mut Client, fingerprint: &str, armored: &str) {
    let node = format!("{}:{fingerprint}", xmpp_parsers::ns::OX_PUBKEYS);
    // Обёртка `<pubsub>` + `<pubkey><data>` (§4.1). Голый `<publish>`,
    // который сериализует `Publish` из xmpp_parsers, до mod_pep не доходил
    // вовсе — Prosody роутит по имени child-элемента и отвечал
    // «Unhandled c2s stanza» (симуляция П.31 поймала это на живом сервере).
    let pubsub_elem = crate::xep_0373::build_pubsub_publish_request(&node, fingerprint, armored);
    let header = IqHeader {
        from: None,
        to: None, // PEP: to=empty means own server
        // Отпечаток в id: вердикт «принято/отклонено» выносит не это место,
        // а диспетчер ответов (ветка `ox-pub-`) — «ушло на провод» никогда
        // не было публикацией, и ранний `info!` об успехе врал три прогона.
        id: format!("ox-pub-{fingerprint}"),
    };
    let iq = Iq::assemble(header, IqPayload::Set(pubsub_elem));
    if let Err(e) = client.send_stanza(iq.into()).await {
        tracing::error!("OX key publish failed: {e}");
    } else {
        tracing::debug!("OX: запрос публикации ключа {fingerprint} в PEP отправлен, ждём result");
    }
}

/// Человекочитаемая метка режима шифрования: один и тот же текст в `/ox`,
/// логах и ответных событиях — `"off" | "auto" | "always"`.
pub(crate) fn ox_mode_label(mode: OxEncryptMode) -> &'static str {
    match mode {
        OxEncryptMode::Off => "off",
        OxEncryptMode::Auto => "auto",
        OxEncryptMode::Always => "always",
    }
}

/// Нормализовать JID ростер-записи через BareJid: сервер может прислать любую
/// раскладку регистра, а `from.to_bare()` в presence-хендлере даёт нижний
/// регистр — несовпадение раздвоит контакт в ростере (RFC 7622 §3.1).
fn normalize_roster_jid(raw: &str) -> String {
    use xmpp_parsers::jid::BareJid;
    BareJid::from_str(raw)
        .map(|b| b.to_string())
        .unwrap_or_else(|_| raw.to_string())
}

/// Наш ли это roster push (RFC 6121 §2.1.6 п. 2). Пуш обязан идти от самого
/// аккаунта: либо без `from` вовсе — тогда он неявно от его bare JID, — либо с
/// `from`, который после снятия ресурса и нормализации совпадает с нашим.
///
/// Игнорировать чужой — прямое требование спецификации, и оно тут не для
/// красоты: roster push — единственная станция от произвольного адресата,
/// которая переписывает список контактов и подписи к ним, а на эти подписи
/// потом смотрит человек, выбирая, кому отправить сообщение.
pub(crate) fn roster_push_authorized(push_from: Option<&str>, account_jid: &str) -> bool {
    use xmpp_parsers::jid::BareJid;
    let Some(raw) = push_from else { return true };
    // Ресурс снимается до парсинга: `from` законно бывает с ресурсом
    // (`from='juliet@example.com/chamber'`), а слэш в корректном JID — только
    // разделитель ресурса (RFC 6120 §2.4).
    let bare = |raw: &str| {
        let head = raw.split('/').next().unwrap_or(raw);
        BareJid::from_str(head).ok().map(|b| b.to_string())
    };
    matches!((bare(raw), bare(account_jid)), (Some(f), Some(m)) if f == m)
}

/// Подтверждение roster push (RFC 6121 §2.1.6): пустой `<iq type='result'/>`
/// с `id` пуша. Требование «supposed to reply» сформулировано как обязанность
/// каждого получившего ресурса; клиент, который молчит, сервер имеет право
/// считать недоступным и пересылать пуш снова — то есть молчание стоило бы
/// повторных push-ей на каждый реальный изменение ростера.
///
/// `to` — адрес отправителя пуша. Когда `from` у пуша отсутствовал (канонический
/// исторический случай), адрес брать неоткуда и в дело идёт `default_jid` —
/// тот же запасной адрес, что и в ответе на ping (XEP-0199).
pub(crate) fn roster_push_ack(to: Jid, id: String) -> Stanza {
    Iq::empty_result(to, id).into()
}

/// Ответ на станцию, которую обработать нечем. На `get`/`set` обязан быть
/// ответ всегда (RFC 6120 §8.2.3 п. 3), а для IQ это ещё и MUST (§8.3.1 п. 1);
/// «не поддерживаем» — это `service-unavailable` с типом ошибки `cancel`
/// (§8.3.3.19). Молчание тут не нейтрально: отправитель не отличает его от
/// потерянного соединения и ждёт таймаута, а `cancel` сказал бы правду —
/// повторять такой запрос смысла нет.
pub(crate) fn iq_service_unavailable(id: String) -> Stanza {
    let err = xmpp_parsers::stanza_error::StanzaError::new(
        xmpp_parsers::stanza_error::ErrorType::Cancel,
        xmpp_parsers::stanza_error::DefinedCondition::ServiceUnavailable,
        "en",
        "Service unavailable",
    );
    Iq::from_error(id, err).into()
}

/// Отказ на станцию из неотраспознанной ветки — и только на запрос. На
/// `result` и `error` отвечать нельзя (RFC 6120 §8.2.3 п. 4), а до этой ветки
/// они долетают наравне с чужими `set`: это обратная сторона наших же
/// запросов. `get` сюда не доходит — все `get` закрыты выше (ping или тот же
/// отказ).
pub(crate) fn iq_refusal(iq: &Iq) -> Option<Stanza> {
    match iq {
        Iq::Set { id, .. } => Some(iq_service_unavailable(id.clone())),
        _ => None,
    }
}

/// Разобрать `<query xmlns='jabber:iq:roster'>` на обычные записи и удаления.
/// Один обход на оба входа — roster result и roster push отличаются только
/// тем, что с удалением делает вызывающая сторона.
fn roster_delta(el: &minidom::Element) -> (Vec<RosterItem>, Vec<String>) {
    let mut items = Vec::new();
    let mut removed = Vec::new();
    for item_el in el.children() {
        if !item_el.is("item", ns::ROSTER) {
            continue;
        }
        let jid = normalize_roster_jid(item_el.attr("jid").unwrap_or(""));
        if item_el.attr("subscription") == Some("remove") {
            removed.push(jid);
            continue;
        }
        let name = item_el.attr("name").map(|s| s.to_string());
        let groups: Vec<String> = item_el
            .children()
            .filter(|g| g.is("group", ns::ROSTER))
            .map(|g| g.text())
            .collect();
        items.push(RosterItem { jid, name, groups });
    }
    (items, removed)
}

/// Разобрать `<query xmlns='jabber:iq:roster'>` из IQ-ответа сервера.
/// Удалений в ответе не бывает: `subscription='remove'` приходит только
/// roster-пушем (RFC 6121 §2.1.6, §2.5.2), так что такая строка в результате —
/// ошибка сервера, и трактуем её как обычную запись.
pub(crate) fn parse_roster_query(el: &minidom::Element) -> Vec<RosterItem> {
    roster_delta(el).0
}

/// Разобрать roster push (RFC 6121 §2.1.6, §2.5.2): сервер сообщает и о
/// новых/изменённых записях, и об удалённых — вторые помечены
/// `subscription='remove'`. До появления этой функции удаление разбиралось
/// как запись, поэтому контакт, удалённый с другого клиента, молча
/// возвращался в ростер.
pub(crate) fn parse_roster_push(el: &minidom::Element) -> (Vec<RosterItem>, Vec<String>) {
    roster_delta(el)
}

/// Включить Carbons (XEP-0280) — IQ-set на `urn:xmpp:carbons:2`.
async fn enable_carbons(client: &mut Client) -> Result<(), Box<dyn std::error::Error>> {
    use xmpp_parsers::iq::{Iq, IqHeader, IqPayload};

    let set = minidom::Element::builder("enable", "urn:xmpp:carbons:2").build();
    let header = IqHeader {
        from: None,
        to: None,
        id: format!("carbons-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
    };
    let iq = Iq::assemble(header, IqPayload::Set(set));
    client.send_stanza(iq.into()).await?;
    tracing::info!("Carbons enable sent");
    Ok(())
}

/// Проверить OX-подпись (XEP-0373) в сообщении и отправить результат в TUI.
///
/// Используется в обоих путях: carbons (forwarded сообщение) и обычные
/// сообщения. `body` — текст тела, `msg` — вся станция (для payload).
/// Прочитать `<openpgp>` станции, если в нём шифротекст (XEP-0373).
///
/// Возвращает `Some(plaintext)`, когда контейнер был шифротекстом и прочитался:
/// звать его надо **до** записи в историю и до публикации UI-события, иначе и
/// туда, и туда уедет base64 из `<body/>`-заглушки, а расшифрованный текст не
/// останется нигде. `None` — показать прежнее тело (контейнера нет, там
/// подпись, либо прочесть нечем).
///
/// `mine` — станция наша (carbon `<sent/>`, эхо, наша же строка архива): такие
/// проверяем собственным ключом, signcrypt шифрует и подписывает отправителя.
/// Подпись проверенного чужого сообщения уходит тем же `OxSignature`, что и
/// подпись открытая, — лента красит 🔑/⚠ их одинаково. Молча проглотать
/// нечитаемый шифротекст нельзя: собеседник решил бы, что всё дошло.
fn ox_open_incoming(
    blob: Option<Vec<u8>>,
    from: &Jid,
    mine: bool,
    ox_state: &OxState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) -> Option<String> {
    let blob = blob?;
    if !ox_state.is_active() {
        return None;
    }
    let mgr = ox_state.manager.as_ref()?;
    let sender_armor = if mine {
        mgr.public_key_armored().ok()
    } else {
        ox_state.key_cache.get(&from.to_bare()).cloned()
    };
    match ox_incoming(&blob, mgr, sender_armor.as_deref()) {
        OxIncoming::Untouched => None,
        OxIncoming::Undecryptable(reason) => {
            let _ = event_tx.send(XmppEvent::OxUndecryptable {
                from: from.clone(),
                reason,
            });
            None
        }
        OxIncoming::Decrypted(opened) => {
            // Своему сообщению бейдж не нужен, а `ox_sig_status` ключуется по
            // собеседнику: наша собственная подпись отравила бы разметку его
            // реплик. И «подписи нет» не помечаем ⚠ — crypt-only от третьей
            // реализации не означает «подпись не сошлась».
            if !mine && opened.signer.is_some() {
                let _ = event_tx.send(XmppEvent::OxSignature {
                    from: from.clone(),
                    valid: opened.signature_ok,
                    fingerprint: opened.signer.clone(),
                });
            }
            Some(opened.text)
        }
    }
}

fn check_ox_signature(
    msg: &Message,
    ox_state: &mut OxState,
    from: &Jid,
    body: &str,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) {
    if let Some(ox_payload) = extract_ox_payload(msg) {
        if ox_payload_kind(&ox_payload) == OxPayloadKind::Encrypted {
            // Шифротекст разобран при извлечении тела (`ox_open_incoming`), и
            // подпись там проверена внутри `decrypt`: верифицировать
            // шифротекст как detached-подпись нечем.
            return;
        }
        if ox_state.is_active() {
            let bare_from = from.to_bare();
            if let Some(armored_key) = ox_state.key_cache.get(&bare_from) {
                let signer_fpr = fingerprint_of_armored(armored_key).ok();
                match OxManager::verify(armored_key, body.as_bytes(), &ox_payload) {
                    Ok(true) => {
                        tracing::debug!("OX signature valid from {bare_from}");
                        let _ = event_tx.send(XmppEvent::OxSignature {
                            from: from.clone(),
                            valid: true,
                            fingerprint: signer_fpr.clone(),
                        });
                    }
                    Ok(false) => {
                        tracing::warn!("OX signature INVALID from {bare_from}");
                        let _ = event_tx.send(XmppEvent::OxSignature {
                            from: from.clone(),
                            valid: false,
                            fingerprint: signer_fpr,
                        });
                    }
                    Err(e) => {
                        tracing::debug!("OX verify error from {bare_from}: {e}");
                    }
                }
            } else {
                tracing::debug!("OX payload from {bare_from} but key not cached");
            }
        }
    }
}

/// Carbon-копия станции (XEP-0280).
struct Carbon {
    /// `true` — `<sent/>` (я отправил это с другого ресурса), `false` — `<received/>`.
    sent: bool,
    /// Пересланная станза дословно.
    inner: Message,
    /// Собеседник: автор для `<received/>`, получатель для `<sent/>` (у моих
    /// станзий `from` сервер часто не пересылает).
    from: Jid,
    /// Тело, извлечённое прямым разбором XML (не из `inner.bodies`, который
    /// может не заполниться при `Message::try_from`).
    body: String,
    ids: Vec<(String, IdKind)>,
    stamp: Option<i64>,
}

/// Извлечь carbons-пересланное сообщение.
///
/// Carbons (XEP-0280) оборачивает сообщения с других ресурсов:
/// `<message>` → `<received xmlns='urn:xmpp:carbons:2'>` | `<sent xmlns='urn:xmpp:carbons:2'>`
/// → `<forwarded xmlns='urn:xmpp:forward:0'>` → `<message xmlns='jabber:client'>`.
fn extract_carbons(msg: &Message) -> Option<Carbon> {
    let carbons_ns = "urn:xmpp:carbons:2";
    for el in &msg.payloads {
        let sent = el.is("sent", carbons_ns);
        if !sent && !el.is("received", carbons_ns) {
            continue;
        }
        for child in el.children() {
            if !child.is("forwarded", "urn:xmpp:forward:0") {
                continue;
            }
            for msg_el in child.children() {
                if !msg_el.is("message", "jabber:client") {
                    continue;
                }
                let Ok(inner) = Message::try_from(msg_el.clone()) else {
                    continue;
                };
                // `from`/`to` берём из разобранной станции, а не из атрибутов
                // обёртки: их значения означают разное в `<sent/>` и `<received/>`.
                // Проверяем и `from`, и `to` (как mcabber): malformed carbon
                // без одного из них — подозрительная станция.
                let Some(from) = inner.from.clone().or_else(|| inner.to.clone()) else {
                    continue;
                };
                if inner.to.is_none() {
                    tracing::debug!("Malformed carbon: inner message has no 'to'");
                    continue;
                }
                let body = msg_el.children()
                    .find(|e| e.is("body", "jabber:client"))
                    .map(|e| e.text())
                    .unwrap_or_default();
                let stamp = extract_delay(&inner);
                let ids = message_ids(&inner);
                return Some(Carbon { sent, inner, body, from, ids, stamp });
            }
        }
    }
    None
}

/// Извлечь chat state (XEP-0085) из сообщения.
///
/// Проверяет payloads на элементы:
/// `<composing xmlns='http://jabber.org/protocol/chatstates'/>`
/// `<paused xmlns='...'/>`, `<active xmlns='...'/>`, `<inactive ...>`, `<gone ...>`.
fn extract_chat_state(msg: &Message) -> Option<String> {
    let ns = "http://jabber.org/protocol/chatstates";
    let states = ["active", "composing", "paused", "inactive", "gone"];
    for el in &msg.payloads {
        if el.ns() == ns {
            let name = el.name().to_string();
            if states.contains(&name.as_str()) {
                return Some(name);
            }
        }
    }
    None
}

/// Извлечь chat marker (XEP-0333) из сообщения.
///
/// Проверяет payloads на элементы:
/// `<received xmlns='urn:xmpp:chat-markers:0' id='...'/>`,
/// `<displayed xmlns='...' id='...'/>`, `<acknowledged xmlns='...' id='...'/>`.
/// Возвращает (тип_маркера, id_маркируемого_сообщения).
fn extract_chat_marker(msg: &Message) -> Option<(String, Option<String>)> {
    let ns = "urn:xmpp:chat-markers:0";
    let markers = ["received", "displayed", "acknowledged"];
    for el in &msg.payloads {
        if el.ns() == ns && markers.contains(&el.name()) {
            let marker = el.name().to_string();
            let mid = el.attr("id").map(|s| s.to_string());
            return Some((marker, mid));
        }
    }
    None
}

/// XEP-0184: проверить, содержит ли сообщение запрос подтверждения.
fn has_receipt_request(msg: &Message) -> bool {
    let ns = "urn:xmpp:receipts";
    msg.payloads.iter().any(|el| el.is("request", ns))
}

/// Отвечать ли на пришедший `<request/>`.
///
/// Только на личное сообщение. Рекорд собирается на адрес автора станции, а
/// автор комнатной реплики — `room@conf/nick`; станция на полный JID
/// участника есть личное сообщение этому участнику (XEP-0045 §7.5). Значит,
/// одно чтение комнаты заводило приватную переписку: ответ улетал каждому,
/// кто просит подтверждение, и отдельно мне самому — комната возвращает мою
/// же станцию с моим `<request/>`. Даже отвечать на комнатный запрос нельзя
/// «по-правильному»: XEP-0184 §7 требует слать такой рекорд на голый JID
/// комнаты, а не участнику. Не отвечаем вовсе — см. [`body_message`], куда
/// запрос в комнату больше не уходит.
///
/// `local_bare` — голый JID текущего пользователя (строка), чтобы не отвечать
/// на запросы от самих себя (carbons `<sent/>` содержат наше же сообщение
/// с `<request/>`, отвечать на него не надо).
fn should_answer_receipt(msg: &Message, local_bare: &str) -> bool {
    if msg.type_ == xmpp_parsers::message::MessageType::Groupchat {
        return false;
    }
    if !has_receipt_request(msg) {
        return false;
    }
    // Не отвечаем на запросы от самих себя: carbon `<sent/>` пересылает
    // наше же исходящее сообщение с `<request/>`, отвечать на него — значит
    // слать рекорд самому себе.
    if let Some(from) = &msg.from {
        if bare_key(&from.to_string()) == local_bare {
            return false;
        }
    }
    true
}

/// XEP-0184: извлечь id подтверждения доставки из сообщения.
fn extract_receipt(msg: &Message) -> Option<String> {
    let ns = "urn:xmpp:receipts";
    for el in &msg.payloads {
        if el.is("received", ns) {
            return el.attr("id").map(|s| s.to_string());
        }
    }
    None
}

/// XEP-0184: элемент `<received/>` для подтверждения доставки.
///
/// `msg_id` — `@id` входящей станции, то есть данные собеседника, а не наши.
/// Собирать станцию приходилось бы перебором и `.expect()` на разборе
/// собственной строки, если подставлять id в шаблон: `&` в идентификаторе
/// (на проводе `&amp;`, а у нас уже разэкранированная) делал XML битым и
/// ронял XMPP-задачу, а кавычка обрывала атрибут — значение портилось молча,
/// а следующее за ней оказалось бы разметкой в станции, отправленной от нашего
/// имени. minidom экранирует значение сам и разбора не требует.
fn receipt_element(msg_id: Option<&str>) -> minidom::Element {
    let mut builder = minidom::Element::builder("received", "urn:xmpp:receipts");
    if let Some(id) = msg_id {
        builder = builder.attr(minidom::rxml::xml_ncname!("id").to_owned(), id);
    }
    builder.build()
}

/// XEP-0184: отправить подтверждение доставки.
async fn send_receipt(client: &mut Client, to: &Jid, msg_id: Option<&str>) {
    let mut msg = Message::new(Some(to.clone()));
    msg.payloads.push(receipt_element(msg_id));
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send receipt failed: {e}");
    }
}

/// Структурированные результаты поиска по FTS5 с highlight-маркерами.
///
/// Замок истории общий с записью входящих сообщений, а отравление мьютекса
/// необратимо и локально не предотвратимо. `unwrap()` здесь был единственным
/// из четырёх обращений к этому мьютексу, кто отравления не прощал: любая
/// паника, заставшая замок занятым, делала каждое последующее `/search`
/// паникой задачи XMPP, а с задачей умирал и канал событий — TUI выходил,
/// приняв обрыв за штатный разрыв. Отказ отвечает пустым списком, а лог
/// идёт в `tracing` — TUI сам покажет "No results" или отобразит ошибку.
///
/// `pub(crate)`, а не приватная: тем же ходом отвечает `/search` сам TUI, когда
/// соединения нет — ветка `XmppCommand::Search` живёт в цикле соединения и между
/// попытками переподключения команд не читает, а поиск ходит только в локальный
/// SQLite. Оба вызова идут через один кеш `SEARCH_CACHE`.
pub(crate) fn search_items(
    history: &Arc<Mutex<History>>,
    query: &str,
) -> Vec<SearchResultItem> {
    let (text, filter) = crate::history::parse_search_query(query);
    let key = cache_key(&text, &filter);

    // Проверяем кеш
    {
        let cache = SEARCH_CACHE.lock().unwrap();
        if let Some(cached) = cache.get(&key) {
            if !cached.is_empty() {
                return cached.clone();
            }
        }
    }

    let Ok(store) = history.lock() else {
        tracing::error!("Search refused: history lock is poisoned");
        return vec![];
    };
    let results = match filter.from_jid.as_deref() {
        // Поиск внутри контакта идёт отдельным запросом: адрес попадает в
        // `WHERE`, а не в `MATCH` (см. `History::search_peer`). Здесь только
        // «чистый» фильтр по контакту — с `after:`/`before:`/`dir:` справляется
        // общий путь, у `search_peer` таких параметров нет.
        Some(jid)
            if text.is_empty()
                || (filter.after.is_none() && filter.before.is_none() && filter.direction.is_none()) =>
        {
            store.search_peer(jid, &text, 50)
        }
        _ => store.search_with_context(&text, 50, 3, &filter),
    };
    let results = match results {
        Ok(items) => items,
        Err(e) => {
            tracing::error!("Search failed: {e}");
            vec![]
        }
    };

    // Сохраняем в кеш (даже пустой — чтобы не долбить БД одним запросом)
    let mut cache = SEARCH_CACHE.lock().unwrap();
    cache.insert(key, results.clone());
    results
}

/// Сбросить кеш результатов поиска. Обязателен после любой правки истории,
/// которую пользователь мог видеть в `/search`: кеш отдаёт и пустой ответ,
/// поэтому удалённый разговор иначе продолжал бы всплывать в выдаче до
/// перезапуска клиента.
pub fn invalidate_search_cache() {
    if let Ok(mut cache) = SEARCH_CACHE.lock() {
        cache.invalidate();
    }
}

// ---------------------------------------------------------------------------
// File Transfer — command handler & IQ handler
// ---------------------------------------------------------------------------

/// Обработать FT-related IQ результат/ошибку (slot + disco#info).
async fn handle_ft_iq(
    iq: &Iq,
    iq_id: &str,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    ft_state: &mut xep_0363::FtState,
) -> bool {
    match iq {
        Iq::Result { id, payload: Some(el), .. } if id == iq_id => {
            // --- Слот HTTP Upload получен ---
            if el.is("slot", xep_0363::NS_HTTP_UPLOAD) {
                if let Some(slot) = xep_0363::parse_slot_response(el) {
                    if let Some(pending) = ft_state.pending_slots.remove(id) {
                        // Извлекаем данные до spawn, чтобы не заимствовать
                        let tx = event_tx.clone();
                        let get_url = slot.get_url.clone();
                        let peer = pending.peer.clone();
                        let id = id.clone();
                        let tls_pins = ft_state.upload_tls_pins.clone();
                        // Уведомляем TUI о начале PUT
                        let _ = event_tx.send(XmppEvent::FileTransfer(
                            FtEvent::UploadPutStarted { id: id.clone() },
                        ));

                        tokio::spawn(async move {
                            match perform_http_put(&slot, &pending.data, &pending.mime_type, &tls_pins)
                                .await
                            {
                                Ok(()) => {
                                    tracing::info!("HTTP Upload successful: {get_url}");
                                    let _ = tx.send(XmppEvent::FileTransfer(
                                        FtEvent::UploadComplete {
                                            id,
                                            get_url,
                                            peer,
                                        },
                                    ));
                                }
                                Err(e) => {
                                    // Причина берётся из всей цепочки: Display
                                    // reqwest говорит «error sending request»,
                                    // а виновник — в source(). Имя файла тоже
                                    // здесь: id слота человеку ни о чём не
                                    // говорит, а загрузок за сессию бывает
                                    // несколько.
                                    let reason = xep_0363::http_error_text(&slot.put_url, &*e);
                                    tracing::error!("HTTP Upload PUT failed: {reason}");
                                    let _ = tx.send(XmppEvent::FileTransfer(
                                        FtEvent::UploadFailed {
                                            id,
                                            error: format!("{} — {reason}", pending.filename),
                                        },
                                    ));
                                }
                            }
                        });
                        return true;
                    }
                }
                return false;
            }

            false
        }
        Iq::Error { id, .. } if id == iq_id => {
            if id.starts_with("upload-") {
                if let Some(_pending) = ft_state.pending_slots.remove(id) {
                    // Причина берётся из разобранного `StanzaError`: `payload`
                    // с провода — эхо запроса либо ничего, требовать его
                    // означало молча потерять любой отказ сервера.
                    let slot_err = match iq {
                        Iq::Error { error, .. } => {
                            xep_0363::slot_error_from_stanza(error)
                        }
                        _ => xep_0363::UploadSlotError::Other {
                            condition: "unknown".into(),
                            text: String::new(),
                        },
                    };
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            id: id.clone(),
                            error: slot_err,
                        },
                    ));
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Прочитать файл с потолком: `cap` байт, 0 — без потолка. Перебор
/// означает, что файл вырос между metadata и чтением, — локальный кап
/// существует именно ради памяти, поэтому лишнего не дочитываем.
pub(crate) async fn read_capped(
    path: &std::path::Path,
    cap: u64,
    cap_label: &str,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt;
    let shown = path.display();
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Cannot open '{shown}': {e}"))?;
    let mut buf: Vec<u8> = Vec::new();
    let read = if cap > 0 {
        tokio::io::AsyncReadExt::take(&mut file, cap + 1)
            .read_to_end(&mut buf)
            .await
    } else {
        file.read_to_end(&mut buf).await
    }
    .map_err(|e| format!("Cannot read '{shown}': {e}"))?;
    if cap > 0 && read as u64 > cap {
        return Err(format!(
            "File outgrew {cap_label} = {cap} bytes while being read ({read} bytes so far)"
        ));
    }
    Ok(buf)
}

/// Читатель path-команд: файл грузится отдельной задачей — воркер во время
/// чтения свободен рантайму, событийный цикл не ждёт, GUI не участвует
/// вовсе (Ш27; у MAM-страниц тот же диагноз был в Ш23). Исход исхода
/// решает вызвавшая ветка: `report` приходит из task'а.
fn spawn_file_reader(
    path: std::path::PathBuf,
    cap: u64,
    cap_label: &'static str,
    report: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) {
    tokio::spawn(async move {
        report(read_capped(&path, cap, cap_label).await);
    });
}

/// Обработать команду файлообмена (HTTP Upload / IBB).
///
/// Файл — гость с диска, не из GUI-кучи: GUI присылает путь (Ш27), а
/// path-варианты команд здесь же превращаются в байтовые — читатель доносит
/// загруженное в ту же очередь, каким путём пришла команда из GUI.
#[allow(clippy::too_many_arguments)] // канал команд пришёл в довесок к каналу событий
async fn handle_ft_command(
    cmd: FtCommand,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    ft_state: &mut xep_0363::FtState,
    upload_config: &crate::config::UploadConfig,
    history: &Arc<Mutex<History>>,
    local_jid: &str,
) {
    match cmd {
        FtCommand::RequestSlotPath { id, filename, file_size: _, mime_type, path, peer } => {
            // Кап держит читатель: metadata отдельно не спрашиваем, иначе
            // между проверкой и чтением файл мог вырасти за кап, а деньги
            // (память) платятся именно на чтении.
            let event_tx = event_tx.clone();
            let cmd_tx = cmd_tx.clone();
            spawn_file_reader(path, upload_config.max_size, "[account.upload].max_size", move |outcome| match outcome {
                Ok(data) => {
                    let loaded = FtCommand::RequestSlot {
                        id: id.clone(),
                        filename,
                        file_size: data.len() as u64,
                        mime_type,
                        data: std::sync::Arc::new(data),
                        peer,
                    };
                    if cmd_tx.send(XmppCommand::FileTransfer(loaded)).is_err() {
                        let _ = event_tx.send(XmppEvent::FileTransfer(
                            FtEvent::UploadSlotFailed {
                                id,
                                error: xep_0363::UploadSlotError::Other {
                                    condition: "service-unavailable".into(),
                                    text: "connection task is gone — upload dropped".into(),
                                },
                            },
                        ));
                    }
                }
                Err(reason) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            id,
                            error: xep_0363::UploadSlotError::Other {
                                condition: "internal-server-error".into(),
                                text: reason,
                            },
                        },
                    ));
                }
            });
        }
        FtCommand::IbbSendPath { peer, filename, path } => {
            // Отказ по конфигу — до всякого чтения: `ibb_start(…, 0)`
            // проверяет включённость (нулевой размер кап не пересекает),
            // а размер досмотрит читатель со ссылкой на кап.
            if let Err(reason) = xep_0363::ibb_start(upload_config, 0) {
                let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::IbbSessionFailed {
                    sid: String::new(),
                    error: reason,
                }));
                return;
            }
            let event_tx = event_tx.clone();
            let cmd_tx = cmd_tx.clone();
            spawn_file_reader(path, upload_config.ibb_max_size, "[account.upload].ibb_max_size", move |outcome| match outcome {
                Ok(data) => {
                    let loaded = FtCommand::IbbSend {
                        peer: peer.clone(),
                        data,
                        filename,
                    };
                    if cmd_tx.send(XmppCommand::FileTransfer(loaded)).is_err() {
                        let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::IbbSessionFailed {
                            sid: String::new(),
                            error: "connection task is gone — transfer dropped".into(),
                        }));
                    }
                }
                Err(reason) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::IbbSessionFailed {
                        sid: String::new(),
                        error: reason,
                    }));
                }
            });
        }
        FtCommand::S5bSendPath { peer, filename, path } => {
            // Тот же порядок, что у IBB: конфиг дешевле диска, а кап держит
            // читатель — отказ наступает до того, как байты займут память.
            if !upload_config.s5b_enabled {
                let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                    sid: None,
                    step: "config".to_string(),
                    error: "SOCKS5 bytestreams disabled ([account.upload].s5b_enabled = false)"
                        .to_string(),
                }));
                return;
            }
            let event_tx = event_tx.clone();
            let cmd_tx = cmd_tx.clone();
            spawn_file_reader(path, upload_config.max_size, "[account.upload].max_size", move |outcome| match outcome {
                Ok(data) => {
                    let loaded = FtCommand::S5bSend {
                        peer,
                        filename,
                        data: std::sync::Arc::new(data),
                    };
                    if cmd_tx.send(XmppCommand::FileTransfer(loaded)).is_err() {
                        let _ = event_tx.send(XmppEvent::FileTransfer(
                            FtEvent::S5bFailed {
                                sid: None,
                                step: "read".to_string(),
                                error: "connection task is gone — transfer dropped".into(),
                            },
                        ));
                    }
                }
                Err(reason) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::S5bFailed {
                            sid: None,
                            step: "read".to_string(),
                            error: reason,
                        },
                    ));
                }
            });
        }
        other => {
            ft_transfer_loaded(
                other, client, event_tx, cmd_tx, ft_state, upload_config, history, local_jid,
            ).await;
        }
    }
}

/// Пересылка уже загруженного файла (Ш27): путь отработал читателя, в
/// команде байты — сюда GUI не заглядывает, и диска отсюда не видим.
async fn ft_transfer_loaded(
    cmd: FtCommand,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    ft_state: &mut xep_0363::FtState,
    upload_config: &crate::config::UploadConfig,
    _history: &Arc<Mutex<History>>,
    local_jid: &str,
) {
    match cmd {
        FtCommand::RequestSlot { id, filename, file_size, mime_type, data, peer } => {
            // Проверка: включён ли HTTP Upload в конфиге
            if !upload_config.enabled {
                let _ = event_tx.send(XmppEvent::FileTransfer(
                    FtEvent::UploadSlotFailed {
                        id,
                        error: xep_0363::UploadSlotError::Other {
                            condition: "not-allowed".into(),
                            text: "HTTP Upload is disabled in config ([account.upload].enabled = false)".into(),
                        },
                    },
                ));
                return;
            }

            // Если upload-сервис не известен — пытаемся discover или сообщаем контекстную ошибку
            let service = match &ft_state.upload_service {
                Some(s) => s.clone(),
                None => {
                    let context = if ft_state.discovery_in_flight {
                        "Upload service discovery is in progress, please retry in a moment."
                    } else if upload_config.service.is_some() {
                        "Upload service configured but discovery failed. Check [account.upload].service JID and connectivity."
                    } else {
                        "No upload service discovered. Reconnect to trigger discovery, or set [account.upload].service explicitly."
                    };
                    // Discovery ещё не шло — начинаем его прямо сейчас, по
                    // той же машине: явный сервис из конфига зондируется один
                    // (feature всё равно проверяется, XEP-0363 §3), иначе —
                    // спрашиваем disco#items у домена сервера.
                    if !ft_state.discovery_in_flight {
                        match upload_config.service.as_ref() {
                            Some(svc) => match svc.parse::<Jid>() {
                                Ok(jid) => {
                                    probe_upload_candidate(client, ft_state, event_tx, jid).await
                                }
                                Err(e) => tracing::warn!(
                                    "Ignoring [account.upload].service '{svc}': {e}"
                                ),
                            },
                            None => match upload_server_jid(local_jid) {
                                Some(target) => {
                                    ft_state.discovery_in_flight = true;
                                    let items_id = format!("disco-items-{}",
                                        PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                                    ft_state.disco_items_id = Some(items_id.clone());
                                    if let Err(e) = send_disco_get(client, target, items_id, xep_0363::NS_DISCO_ITEMS).await {
                                        ft_state.discovery_in_flight = false;
                                        ft_state.disco_items_id = None;
                                        tracing::warn!("disco#items for upload service triggered from /upload failed: {e}");
                                    }
                                }
                                None => tracing::warn!(
                                    "Cannot derive server domain from '{local_jid}' for upload discovery"
                                ),
                            },
                        }
                    }
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            id,
                            error: xep_0363::UploadSlotError::Other {
                                condition: "service-not-found".into(),
                                text: context.into(),
                            },
                        },
                    ));
                    return;
                }
            };

            // Валидация: если знаем max-file-size — проверяем
            if let Some(max_size) = ft_state.max_file_size {
                if file_size > max_size {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            error: xep_0363::UploadSlotError::FileTooLarge { max_size },
                            id,
                        },
                    ));
                    return;
                }
            }

            let service_jid = match service.parse::<Jid>() {
                Ok(j) => j,
                Err(e) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            error: xep_0363::UploadSlotError::Other {
                                condition: "invalid-jid".into(),
                                text: format!("Invalid upload service JID '{service}': {e}"),
                            },
                            id,
                        },
                    ));
                    return;
                }
            };

            // Строим IQ-get запрос слота
            let slot_xml = xep_0363::build_slot_request(&filename, file_size, &mime_type);
            let slot_el: minidom::Element = match slot_xml.parse() {
                Ok(el) => el,
                Err(e) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::UploadSlotFailed {
                            error: xep_0363::UploadSlotError::Other {
                                condition: "xml-error".into(),
                                text: format!("Failed to build slot request XML: {e}"),
                            },
                            id,
                        },
                    ));
                    return;
                }
            };

            let header = IqHeader {
                from: None,
                to: Some(service_jid),
                id: id.clone(),
            };
            let iq = Iq::assemble(header, IqPayload::Get(slot_el));

            // Сохраняем pending-запрос
            ft_state.pending_slots.insert(id.clone(), xep_0363::PendingSlot {
                filename,
                file_size,
                mime_type,
                data,
                peer,
            });

            if let Err(e) = client.send_stanza(iq.into()).await {
                ft_state.pending_slots.remove(&id);
                let _ = event_tx.send(XmppEvent::FileTransfer(
                    FtEvent::UploadSlotFailed {
                        error: xep_0363::UploadSlotError::Other {
                            condition: "send-failed".into(),
                            text: format!("Failed to send slot request: {e}"),
                        },
                        id,
                    },
                ));
            } else {
                tracing::info!("HTTP Upload slot request sent (id={id})");
            }
        }
        FtCommand::IbbSend { peer, data, filename } => {
            // XEP-0047: IQ-set <open> → IQ-result → <data seq=N>... → ... → <close>
            // Пускать ли передачу и каким блоком решает `[account.upload]`;
            // отказ наступает до `<open/>`, поэтому sid здесь ещё неоткуда взять.
            let start = match xep_0363::ibb_start(upload_config, data.len() as u64) {
                Ok(s) => s,
                Err(reason) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::IbbSessionFailed {
                            sid: String::new(),
                            error: reason,
                        },
                    ));
                    return;
                }
            };
            let block_size = start.block_size;

            let sid = xep_0363::new_ibb_sid(&PING_COUNTER);

            let open_xml = xep_0363::build_ibb_open_xml(&sid, block_size);
            let open_el: minidom::Element = match open_xml.parse() {
                Ok(el) => el,
                Err(e) => {
                    let _ = event_tx.send(XmppEvent::FileTransfer(
                        FtEvent::IbbSessionFailed {
                            error: format!("Failed to build IBB Open XML: {e}"),
                            sid,
                        },
                    ));
                    return;
                }
            };

            let open_id = format!("ibb-open-{sid}");
            // Клонируем для возможного remove в случае ошибки send
            let open_id_clone = open_id.clone();
            let header = IqHeader {
                from: None,
                to: Some(peer.clone()),
                id: open_id.clone(),
            };
            let iq = Iq::assemble(header, IqPayload::Set(open_el));

            // Сохраняем как pending open
            ft_state.pending_ibb_opens.insert(open_id, xep_0363::PendingIbbOpen {
                peer: peer.clone(),
                data,
                filename,
                block_size,
                sid: sid.clone(),
            });

            if let Err(e) = client.send_stanza(iq.into()).await {
                ft_state.pending_ibb_opens.remove(&open_id_clone);
                let _ = event_tx.send(XmppEvent::FileTransfer(
                    FtEvent::IbbSessionFailed {
                        error: format!("Failed to send IBB Open: {e}"),
                        sid,
                    },
                ));
            }

            // Об открытии рапортует `ibb_route` — по подтверждению собеседника.
            // Здесь был `IbbSessionOpened` сразу после отправки `<open/>`, и
            // первая строка передачи оказывалась правдивой только в удачном
            // исходе: отказ приходил уже после «session opened».
        }
        FtCommand::QueryStatus => {
            let ibb_sids: Vec<String> = ft_state.ibb_sessions.keys().cloned().collect();
            let _ = event_tx.send(XmppEvent::FileTransfer(
                FtEvent::StatusReport {
                    pending_slots: ft_state.pending_slots.len(),
                    ibb_sessions: ibb_sids,
                    upload_service: ft_state.upload_service.clone(),
                    max_file_size: ft_state.max_file_size,
                    s5b_proxy: s5b_proxy_label(ft_state),
                },
            ));
        }
        FtCommand::S5bSend { peer, filename, data } => {
            if !upload_config.s5b_enabled {
                let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                    sid: None,
                    step: "config".to_string(),
                    error: "SOCKS5 bytestreams disabled ([account.upload].s5b_enabled = false)"
                        .to_string(),
                }));
                return;
            }
            s5b_send_or_queue(client, ft_state, event_tx, cmd_tx, local_jid, peer, filename, data)
                .await;
        }
        // Path-варианты (Ш27) отработал читатель выше: сюда доезжают только
        // байты. Пути отсюда не видно — и видеть не должно.
        FtCommand::RequestSlotPath { .. } | FtCommand::IbbSendPath { .. } | FtCommand::S5bSendPath { .. } => {}
    }
}

/// Метка прокси для статусов: `jid host:port` или None.
fn s5b_proxy_label(ft_state: &xep_0363::FtState) -> Option<String> {
    ft_state
        .s5b_proxy
        .as_ref()
        .map(|(jid, host, port)| format!("{jid} {host}:{port}"))
}

/// Выполнить HTTP PUT для загрузки файла по полученному слоту (XEP-0363 §4-5).
///
/// `tls_pins` — `account.network.tls_pins`: непустой список делает единственным
/// основанием доверия HTTPS-эндпоинту совпадение отпечатка листа (см.
/// `tofu::PinTrustCertVerifier`); пустой оставляет штатную проверку цепочки.
async fn perform_http_put(
    slot: &xep_0363::UploadSlot,
    data: &[u8],
    mime_type: &str,
    tls_pins: &[String],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Адрес слота приходит от компонента, а PUT несёт тело файла: «слот» на
    // 169.254.169.254 или file:// — готовая экзфильтрация, поэтому адрес
    // проверяется до отправки (правила и границы — в `xep_0363::slot_target`).
    let target = xep_0363::slot_target(&slot.put_url)?;

    // Редирект на PUT запрещён: 307/308 обязывают повторить запрос с тем же
    // телом на адресе из Location, а Location прислал тот же компонент — то
    // есть сервер своими руками просит отвезти файл ещё куда-то. По умолчанию
    // reqwest делает до 10 переходов (Red-прогон: 11 соединений, ни ошибки, ни
    // следа в журнале).
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none());
    if !tls_pins.is_empty() {
        // Конфиг rustls попадает в reqwest через `impl Any`-даункаст: если
        //reqwest когда-нибудь соберётся с другой версией rustls, чем наша
        // (tokio-xmpp её же отдаёт), даункаст промахнётся и build() честно
        // ошибётся — тихого откатывания к системным корням тут быть не может.
        let config = crate::tofu::build_upload_client_config(tls_pins.to_vec())
            .map_err(|e| std::io::Error::other(format!("upload TLS config: {e}")))?;
        builder = builder.use_preconfigured_tls(config);
    }
    let client = builder.build()?;

    let mut req = client
        .put(target)
        .body(data.to_vec())
        .header(reqwest::header::CONTENT_TYPE, mime_type);

    // Заголовки из ответа сервера. Берутся не все подряд, а разрешённые §4, и
    // без переводов строк (§8): сервис, которому мы доверяем слот, не должен
    // получать возможность дописать в PUT что угодно или разорвать заголовок.
    for (name, value) in xep_0363::put_headers(&slot.headers) {
        if value.is_empty() {
            continue;
        }
        if let (Ok(h_name), Ok(h_value)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(&value),
        ) {
            req = req.header(h_name, h_value);
        } else {
            tracing::warn!("Skipping invalid upload header: {name}: {value}");
        }
    }

    let resp = req.send().await?;
    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else if status.is_redirection() {
        // У 3xx нет тела, поэтому «HTTP 307: » было бы молчанием: причину
        // отказа называем сами. Куда именно звали — из Location, так же
        // причёсанного, как тело ошибки ниже.
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).to_string())
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect::<String>();
        Err(format!("сервер отказался принять файл и предложил редирект: {location}").into())
    } else {
        // Тело ответа — страница сервиса, а не объяснение: режем до одной
        // строки, иначе в буфер статуса прилетают километры HTML.
        let body: String = resp
            .text()
            .await
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();
        Err(format!("HTTP {status}: {body}").into())
    }
}

// ---------------------------------------------------------------------------
// IBB helpers (XEP-0047)
// ---------------------------------------------------------------------------

/// Станция, которую IBB-машине надо отправить в ответ на подтверждение
/// собеседника. Форма чистая (без `Client`): отправляет вызывающий код, а
/// машина проверяется тестами без подключения — иначе её было бы нечем
/// проверить, что и проделало дыру с ошибками собеседника.
#[derive(Debug, Clone)]
pub(crate) struct IbbOut {
    pub sid: String,
    pub to: Jid,
    pub id: String,
    pub payload: minidom::Element,
}

/// Реакция машины на ответ собеседника: что отправить и что показать.
#[derive(Debug, Default)]
pub(crate) struct IbbStep {
    pub out: Vec<IbbOut>,
    pub events: Vec<FtEvent>,
}

/// Сколько `<data/>` висит неподтверждёнными. Один, то есть стоп-энд-вейт. Это
/// не незнание XEP-0047 §5 («The sender of a data chunk need not wait for these
/// acknowledgements before sending further stanzas»): окно в восемь станций
/// было написано, прогнано через machine-тесты и измерено — и оказалось в пять
/// раз ХУЖЕ, 5.102 с против 0.937 с на тех же 4 MiB при том же процессорном
/// времени (290 мС против 280 мС).
///
/// Вина не протокольная, а петля Нагла. MSS loopback-интерфейса — 64 KiB
/// (mtu 65536), так что станция блока (5.5 KiB) выглядит для ядра «малым»
/// сегментом, а такой Нагл выпускает только когда нечего подтверждать.
/// Стоп-энд-вейт под это правило не попадает: наш блок всегда уходит ответом на
/// пришедшее подтверждение, и ACK едет с ним же. Окно же рождает пачку малых
/// сегментов и тишину после неё — и в приходе у пира вставал простой 76-82 мС:
/// 20 шагов ≥50 мС на 1.58 с из 2.01 с учтённого пиром времени прихода. Между
/// простоями конвейер, кстати, ехал нормально: 1.17 мС/блок против
/// 0.80 мС/блок у стоп-энд-вейта.
///
/// На реальной сети с MSS 1500 тот же блок уходит четырьмя полными сегментами,
/// под правило Нагла не попадает, и окно скорее всего окупится: петля там стоит
/// не 0.6 мС, а десятки. Но на этом стенде окно неизмеримо в принципе, а везти
/// пятикратную пессимизацию по единственной доступной мере нельзя. Что решило
/// бы вопрос иначе: нога с честным MSS (veth в netns) либо TCP_MAXSEG на
/// сокете, которого tokio-xmpp нам всё равно не отдаёт.
fn ibb_advance(ft: &mut xep_0363::FtState, sid: &str, step: &mut IbbStep) {
    let Some(sess) = ft.outgoing_ibb.get(sid) else { return };
    let seq = sess.next_seq;
    let total = sess.total_chunks;

    if seq as usize >= total {
        // Все чанки отправлены → Close. Сессию НЕ убираем: её снимет
        // подтверждение на close (и только тогда машина рапортует о готовности).
        let peer = sess.peer.clone();
        match xep_0363::build_ibb_close_xml(sid).parse() {
            Ok(payload) => step.out.push(IbbOut {
                sid: sid.to_string(),
                to: peer,
                id: format!("ibb-close-{sid}"),
                payload,
            }),
            Err(e) => step.events.push(FtEvent::IbbSessionFailed {
                sid: sid.to_string(),
                error: format!("Failed to build IBB Close XML: {e}"),
            }),
        }
        return;
    }

    // `chunk` заимствован, а не клонирован: копия всего блока ради одной
    // сериализации была единственной лишней копией на пути передачи (Ш29).
    let Some(chunk) = sess.chunks.get(seq as usize) else { return };
    let to = sess.peer.clone();
    match xep_0363::build_ibb_data_xml(sid, seq, chunk).parse() {
        Ok(payload) => step.out.push(IbbOut {
            sid: sid.to_string(),
            to,
            id: format!("ibb-data-{sid}-{seq}"),
            payload,
        }),
        Err(e) => {
            step.events.push(FtEvent::IbbSessionFailed {
                sid: sid.to_string(),
                error: format!("Failed to build IBB Data XML: {e}"),
            });
            return;
        }
    }
    if let Some(o) = ft.outgoing_ibb.get_mut(sid) {
        o.next_seq = seq.wrapping_add(1);
    }
}

/// Ответ на наш исходящий IBB IQ (XEP-0047 §4-6). `None` — станция не к нашей
/// машине (id вне IBB-алфавита), её разбирает общий код.
pub(crate) fn ibb_route(iq: &Iq, ft: &mut xep_0363::FtState) -> Option<IbbStep> {
    // `id` есть и у `result`, и у `error` (RFC 6120 §8.2.3). Прежний разбор брал
    // id только у `result`, из-за чего вся отказная ветка была недостижимой:
    // отказ собеседника тонул в молчании сразу после «session opened».
    let (id, refusal) = match iq {
        Iq::Result { id, .. } => (id.clone(), None),
        Iq::Error { id, .. } => (id.clone(), Some(extract_iq_error_text(iq))),
        _ => return None,
    };
    let mut step = IbbStep::default();

    if let Some(sid) = id.strip_prefix("ibb-open-") {
        let pending = ft.pending_ibb_opens.remove(&id);
        if let Some(reason) = refusal {
            let peer = pending
                .map(|p| p.peer.to_string())
                .unwrap_or_else(|| "peer".to_string());
            ft.outgoing_ibb.remove(sid);
            step.events.push(FtEvent::IbbSessionFailed {
                sid: sid.to_string(),
                error: format!("open rejected by {peer}: {reason}"),
            });
        } else if let Some(pending) = pending {
            step.events.push(FtEvent::IbbSessionOpened {
                sid: sid.to_string(),
                from: pending.peer.clone(),
                block_size: pending.block_size,
            });
            let chunks = xep_0363::chunk_data(&pending.data, pending.block_size as usize);
            let total_chunks = chunks.len();
            // Ш28: машина немела в журнале от первой станции до финала —
            // стендовый замер не мог отделить передачу от очереди событий.
            // INFO: событие раз на сессию, и INFO-прогон свободен от
            // per-stanza дампов, которые раздувают измеряемый интервал.
            tracing::info!(
                "IBB opened (sid={sid}, peer={}, block={}, chunks={total_chunks}, bytes={})",
                pending.peer,
                pending.block_size,
                pending.data.len(),
            );
            ft.outgoing_ibb.insert(
                sid.to_string(),
                xep_0363::OutgoingIbb {
                    peer: pending.peer.clone(),
                    filename: pending.filename,
                    chunks,
                    next_seq: 0,
                    total_chunks,
                },
            );
            ibb_advance(ft, sid, &mut step);
        }
        return Some(step);
    }

    if let Some(rest) = id.strip_prefix("ibb-data-") {
        // sid сам содержит дефис («ibb-7»), так что режем по последнему.
        let sid = rest.rsplit_once('-').map(|(sid, _seq)| sid);
        if let (Some(sid), Some(reason)) = (sid, refusal) {
            let peer = ft
                .outgoing_ibb
                .remove(sid)
                .map(|o| o.peer.to_string())
                .unwrap_or_else(|| "peer".to_string());
            step.events.push(FtEvent::IbbSessionFailed {
                sid: sid.to_string(),
                error: format!("chunk rejected by {peer}: {reason}"),
            });
        } else if let Some(sid) = sid {
            ibb_advance(ft, sid, &mut step);
        }
        return Some(step);
    }

    if let Some(sid) = id.strip_prefix("ibb-close-") {
        let out = ft.outgoing_ibb.remove(sid);
        if let Some(reason) = refusal {
            let peer = out
                .map(|o| o.peer.to_string())
                .unwrap_or_else(|| "peer".to_string());
            step.events.push(FtEvent::IbbSessionFailed {
                sid: sid.to_string(),
                error: format!("close rejected by {peer}: {reason}"),
            });
        } else if let Some(out) = out {
            let bytes: usize = out.chunks.iter().map(|c| c.len()).sum();
            tracing::info!(
                "IBB sent (sid={sid}, peer={}, chunks={}, bytes={bytes})",
                out.peer,
                out.total_chunks,
            );
            step.events.push(FtEvent::IbbSent {
                sid: sid.to_string(),
                peer: out.peer,
            });
        }
        return Some(step);
    }

    None
}

// ---------------------------------------------------------------------------
// SOCKS5 Bytestreams (XEP-0065): машина маршрутов и сокеты
// ---------------------------------------------------------------------------

/// Управление задачей-сокетом по sid: `Start` — пир принял offer и УЖЕ сидит
/// в сокете прокси (`used` — выбранный streamhost; initiator ждал ровно
/// этого, §6.7.3); `Activated` — прокси принял наш `<activate/>` и канал
/// связан, можно лить байты; `Abort` — offer отвергнут или activate
/// отвергнут прокси, задачу сворачивать.
#[derive(Debug, Clone)]
pub(crate) enum S5bCtl {
    Start { used: String },
    Activated,
    Abort(String),
}

/// Реестр живых S5B-задач по sid. Владельцы — сами задачи: регистрируются до
/// отправки offer'а/приёма, снимаются в конце (успех или провал), так что
/// карта не гниёт между передачами.
static S5B_SESSIONS: LazyLock<Mutex<HashMap<String, mpsc::UnboundedSender<S5bCtl>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn s5b_session_register(sid: &str) -> mpsc::UnboundedReceiver<S5bCtl> {
    let (tx, rx) = mpsc::unbounded_channel();
    if let Ok(mut map) = S5B_SESSIONS.lock() {
        map.insert(sid.to_string(), tx);
    }
    rx
}

pub(crate) fn s5b_session_known(sid: &str) -> bool {
    S5B_SESSIONS.lock().is_ok_and(|m| m.contains_key(sid))
}

fn s5b_session_wake(sid: &str, ctl: S5bCtl) {
    let tx = S5B_SESSIONS
        .lock()
        .ok()
        .and_then(|m| m.get(sid).cloned());
    if let Some(tx) = tx {
        let _ = tx.send(ctl);
    }
}

pub(crate) fn s5b_session_drop(sid: &str) {
    if let Ok(mut map) = S5B_SESSIONS.lock() {
        map.remove(sid);
    }
}

/// Исходящий зонд машины S5B: форма одна, различен только NS — disco#items
/// домену, disco#info кандидату, IQ-get `<query xmlns=bytestreams/>` прокси
/// (host:port отдаёт только сам компонент, §3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct S5bProbe {
    pub to: Jid,
    pub id: String,
    pub ns: &'static str,
}

/// Входящий offer, принятый политикой: транспорт поднимет responder-задачу.
#[derive(Debug)]
pub(crate) struct S5bRecv {
    pub sid: String,
    /// Requester — полный JID с провода (DST.ADDR, §6.7).
    pub from: Jid,
    /// Мы, как нас написал заявитель: slixmpp хеширует `to` как видел, и
    /// симметрия держится ровно на том, что обе стороны берут атрибуты
    /// станции, а не догадки.
    pub to: String,
    /// id offer'а — result отправим только после успешного CONNECT (§6.7.3).
    pub iq_id: String,
    pub hosts: Vec<(String, String, u16)>,
}

/// Отказ входящему offer'у (id станции-запроса + condition).
#[derive(Debug)]
pub(crate) struct S5bReject {
    pub id: String,
    pub cond: &'static str,
    /// Заявитель отказа. Станца без `to` серверу к доставке не обязана:
    /// Prosody на ответ без адреса ищет исходящий запрос с таким id, не
    /// находит — и станция молча исчезает (П.33: `result` на чужой offer
    /// утонул именно так).
    pub to: Option<Jid>,
}

/// Реакция чистой машины `s5b_route` — станции и сигналы наружу; сокеты и
/// задачи на транспорте (по образцу `ibb_route`/`upload_route`).
#[derive(Debug, Default)]
pub(crate) struct S5bStep {
    pub out: Vec<S5bProbe>,
    pub events: Vec<FtEvent>,
    /// Принятые входящие offers → responder-задачи.
    pub recv: Vec<S5bRecv>,
    /// Отклонённые входящие offers.
    pub reject: Vec<S5bReject>,
    /// (sid, streamhost-used) принятых offer'ов — разбудить initiator'ы.
    pub wake: Vec<(String, String)>,
    /// (sid, причина) отвергнутых offer'ов — снять initiator'ы.
    pub abort: Vec<(String, String)>,
    /// (sid, None|ошибка) ответы прокси на `<activate/>` — те же каналы,
    /// но шаг другой: здесь уже сидят в сокете с обеих сторон.
    pub activate: Vec<(String, Option<String>)>,
}

/// Отказ на offer — тем же StanzaError-путём, что и остальные ответы (строковые
/// error-IQ не переживают `Iq::try_from`).
pub(crate) fn s5b_reject_stanza(id: String, cond: &str, to: Option<Jid>) -> Stanza {
    use xmpp_parsers::stanza_error::{DefinedCondition, ErrorType, StanzaError};
    let (etype, condition, text) = match cond {
        "bad-request" => (
            ErrorType::Modify,
            DefinedCondition::BadRequest,
            "Malformed bytestreams offer",
        ),
        "item-not-found" => (
            ErrorType::Cancel,
            DefinedCondition::ItemNotFound,
            "No streamhost accepted the connection",
        ),
        "internal-server-error" => (
            ErrorType::Cancel,
            DefinedCondition::InternalServerError,
            "Cannot store the incoming file",
        ),
        _ => (
            ErrorType::Modify,
            DefinedCondition::NotAcceptable,
            "Bytestream offer declined",
        ),
    };
    let err = StanzaError::new(etype, condition, "en", text);
    let mut iq = Iq::from_error(id, err);
    if let Some(to) = to {
        if let Iq::Error { to: slot, .. } = &mut iq {
            *slot = Some(to);
        }
    }
    iq.into()
}

/// Политика приёма входящих S5B (`FT_S5B_ACCEPT`) + «свой» признак для
/// значения `to`: переписка с этим bare JID'ом у нас уже была — мы сами
/// писали первыми не раз и не в первый день.
pub(crate) fn s5b_accept_wanted(
    accept: &str,
    peer_bare: &str,
    history: &Arc<Mutex<History>>,
) -> bool {
    let trusted = if accept.trim().eq_ignore_ascii_case("to") {
        let guard = match history.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .search_peer(peer_bare, "", 50)
            .map(|items| {
                items
                    .iter()
                    .any(|i| i.direction == crate::history::Direction::Outgoing)
            })
            .unwrap_or(false)
    } else {
        false
    };
    crate::xep_0065::accept_policy(accept, peer_bare, trusted)
}

/// Машина XEP-0065: disco-цепочка прокси (§3.2) + ответная половина offer'а
/// (§6.7.3) + входящие offers. Чистая, как `upload_route`: id читается и у
/// result, и у error; сокеты и станции отказа — на транспорте.
pub(crate) fn s5b_route(
    iq: &Iq,
    ft: &mut xep_0363::FtState,
    local_bare: &str,
    accept: &str,
    trusted: bool,
) -> Option<S5bStep> {
    use crate::xep_0065;

    // Входящий offer (мы Target): IQ-set с query/bytestreams и streamhost'ами.
    // Отвечать обязаны строго по `to` заявителя:Prosody станции без адреса не
    // доставляет (см. S5bReject.to). Отдельного `activate` нам не приходит —
    // он идёт по XMPP-потоку заявителя на прокси (см. s5b_run_initiator).
    if let Iq::Set { id, payload, from, to } = iq {
        if !payload.is("query", xep_0065::NS_BYTESTREAMS) {
            return None;
        }
        let from = from.clone()?;
        let mut step = S5bStep::default();
        // Собственная копия (carbons/чужие ресурсы нашего bare) — молча мимо.
        if from.to_bare().as_str() == local_bare {
            return Some(step);
        }
        let sid = xep_0065::query_sid(payload).filter(|s| !s.is_empty());
        let hosts = xep_0065::streamhosts_from_offer(payload);
        let Some(sid) = sid else {
            step.reject.push(S5bReject { id: id.clone(), cond: "bad-request", to: Some(from.clone()) });
            return Some(step);
        };
        if hosts.is_empty() {
            step.reject.push(S5bReject { id: id.clone(), cond: "bad-request", to: Some(from.clone()) });
            return Some(step);
        }
        if s5b_session_known(&sid) {
            step.reject.push(S5bReject { id: id.clone(), cond: "not-acceptable", to: Some(from.clone()) });
            return Some(step);
        }
        if !xep_0065::accept_policy(accept, from.to_bare().as_str(), trusted) {
            tracing::info!("S5B offer from {from} declined (FT_S5B_ACCEPT={accept:?})");
            step.reject.push(S5bReject { id: id.clone(), cond: "not-acceptable", to: Some(from.clone()) });
            return Some(step);
        }
        let to_written = to
            .as_ref()
            .map(|j| j.to_string())
            .unwrap_or_else(|| local_bare.to_string());
        step.events.push(FtEvent::S5bRecvStarted { sid: sid.clone(), from: from.clone() });
        step.recv.push(S5bRecv {
            sid,
            from,
            to: to_written,
            iq_id: id.clone(),
            hosts,
        });
        return Some(step);
    }

    let (id, refusal) = match iq {
        Iq::Result { id, .. } => (id.clone(), None),
        Iq::Error { id, .. } => (id.clone(), Some(extract_iq_error_text(iq))),
        _ => return None,
    };

    // Ответ пира на наш offer. result значит больше, чем кажется: пир отвечает
    // только отсидевшись в сокете прокси (§6.7.3) — по нему будим initiator.
    if id.starts_with("s5bof-") {
        let offer = ft.s5b_offers.remove(&id)?;
        let mut step = S5bStep::default();
        match refusal {
            None => {
                let used = match iq {
                    Iq::Result { payload: Some(el), .. } => xep_0065
                        ::streamhost_used(el)
                        .unwrap_or_else(|| offer.proxy_jid.clone()),
                    _ => offer.proxy_jid.clone(),
                };
                step.events.push(FtEvent::S5bOfferAccepted {
                    sid: offer.sid.clone(),
                    peer: offer.peer.clone(),
                    used: used.clone(),
                });
                step.wake.push((offer.sid, used));
            }
            Some(reason) => {
                step.events.push(FtEvent::S5bFailed {
                    sid: Some(offer.sid.clone()),
                    step: "offer".to_string(),
                    error: format!("peer rejected the offer: {reason}"),
                });
                step.abort.push((offer.sid, reason));
            }
        }
        return Some(step);
    }

    // Ответ прокси на наш `<activate/>` (он ходит по XMPP-потоку, а не по
    // SOCKS-сокету — см. s5b_run_initiator). Sid зашит в id, реестр offers
    // не трогаем: это уже не про offer.
    if let Some(sid) = id.strip_prefix("s5bact-") {
        let mut step = S5bStep::default();
        step.activate.push((sid.to_string(), refusal));
        return Some(step);
    }

    if id.starts_with("s5bdisc-") && ft.s5b_items_id.as_deref() == Some(id.as_str()) {
        ft.s5b_items_id = None;
        let mut step = S5bStep::default();
        let mut cands = match iq {
            Iq::Result { payload: Some(el), .. } if el.is("query", xep_0363::NS_DISCO_ITEMS) => {
                xep_0065::proxy_candidates(el)
            }
            _ => {
                ft.s5b_last_error = Some(refusal.clone().unwrap_or_else(|| {
                    "server answered disco#items with something unexpected".to_string()
                }));
                Vec::new()
            }
        };
        // Компонент не обязан показаться в items домена (у Prosody он и
        // живёт отдельно) — типовые имена пробуем и когда items пустели, и
        // когда домен отказал вовсе (тот же урок, что у upload).
        if let Some((_, domain)) = local_bare.split_once('@') {
            for name in [format!("proxy65.{domain}"), format!("proxy.{domain}")] {
                if !cands.iter().any(|c| c.eq_ignore_ascii_case(&name)) {
                    cands.push(name);
                }
            }
        }
        let mut armed = false;
        for raw in cands.into_iter().take(crate::xep_0065::MAX_PROXY_CANDIDATES) {
            let Ok(jid) = raw.parse::<Jid>() else { continue };
            if jid.to_bare().as_str() == local_bare {
                continue;
            }
            let pid = ft.next_s5b_probe_id("probe");
            ft.s5b_probes.insert(pid.clone(), jid);
            step.out.push(S5bProbe {
                to: ft.s5b_probes[&pid].clone(),
                id: pid,
                ns: xep_0363::NS_DISCO_INFO,
            });
            armed = true;
        }
        ft.s5b_discovery_in_flight = armed;
        if !armed {
            let detail = ft
                .s5b_last_error
                .take()
                .unwrap_or_else(|| "no plausible proxy candidates".to_string());
            step.events.push(FtEvent::S5bProxyNotFound { error: detail });
        }
        return Some(step);
    }

    if id.starts_with("s5bprobe-") {
        let peer = ft.s5b_probes.remove(&id)?;
        let mut step = S5bStep::default();
        match &refusal {
            None => {
                let good = matches!(iq, Iq::Result { payload: Some(el), .. }
                    if el.is("query", xep_0363::NS_DISCO_INFO) && xep_0065::is_s5b_service(el));
                if good {
                    // Identity совпала — теперь сетевой адрес (§3.2: disco
                    // host:port не отдаёт, только сам компонент).
                    let aid = ft.next_s5b_probe_id("addr");
                    ft.s5b_addr_probes.insert(aid.clone(), peer.clone());
                    step.out.push(S5bProbe { to: peer, id: aid, ns: xep_0065::NS_BYTESTREAMS });
                    return Some(step);
                }
                ft.s5b_last_error = Some(format!("{peer} is not a SOCKS5 bytestreams proxy"));
            }
            Some(reason) => ft.s5b_last_error = Some(format!("{peer}: {reason}")),
        }
        if ft.s5b_probes.is_empty() && ft.s5b_addr_probes.is_empty() {
            ft.s5b_discovery_in_flight = false;
            let detail = ft
                .s5b_last_error
                .take()
                .unwrap_or_else(|| "no candidate answered".to_string());
            step.events.push(FtEvent::S5bProxyNotFound { error: detail });
        }
        return Some(step);
    }

    if id.starts_with("s5baddr-") {
        let peer = ft.s5b_addr_probes.remove(&id)?;
        let mut step = S5bStep::default();
        // Ручной пин важнее автоматического: чужой адрес не принимаем, пока
        // пин не отозван (`/ft s5b-proxy auto`).
        let wanted = ft
            .s5b_override
            .as_ref()
            .is_none_or(|pin| pin.eq_ignore_ascii_case(&peer.to_string()));
        let addr = match iq {
            Iq::Result { payload: Some(el), .. } if wanted => {
                xep_0065::proxy_addr_from_query_iq(el)
            }
            _ => None,
        };
        if let (true, Some((host, port))) = (wanted, addr) {
            ft.s5b_proxies
                .insert(peer.to_string(), (host.clone(), port));
            ft.s5b_proxy = Some((peer.to_string(), host.clone(), port));
            ft.s5b_discovery_in_flight = false;
            ft.s5b_last_error = None;
            step.events.push(FtEvent::S5bProxyDiscovered {
                jid: peer.to_string(),
                host,
                port,
            });
            return Some(step);
        }
        ft.s5b_last_error = Some(match refusal {
            Some(reason) => format!("{peer}: {reason}"),
            None => format!("{peer} did not return a usable streamhost address"),
        });
        if ft.s5b_probes.is_empty() && ft.s5b_addr_probes.is_empty() && wanted {
            ft.s5b_discovery_in_flight = false;
            let detail = ft
                .s5b_last_error
                .take()
                .unwrap_or_else(|| "no proxy answered".to_string());
            step.events.push(FtEvent::S5bProxyNotFound { error: detail });
        }
        return Some(step);
    }

    None
}

/// Запуск disco-цепочки (§3.2): items домена → info кандидатов → addr.
/// Повторный вызов, пока цепочка в полёте или прокси уже есть, — пустой.
async fn s5b_discover(
    client: &mut Client,
    ft_state: &mut xep_0363::FtState,
    local_jid: &str,
) {
    if ft_state.s5b_discovery_in_flight || ft_state.s5b_proxy.is_some() {
        return;
    }
    let Some(target) = upload_server_jid(local_jid) else {
        tracing::warn!("cannot derive server domain from {local_jid} for S5B discovery");
        return;
    };
    let id = ft_state.next_s5b_probe_id("disc");
    ft_state.s5b_items_id = Some(id.clone());
    ft_state.s5b_discovery_in_flight = true;
    if let Err(e) = send_disco_get(client, target, id.clone(), xep_0363::NS_DISCO_ITEMS).await {
        ft_state.s5b_discovery_in_flight = false;
        ft_state.s5b_items_id = None;
        tracing::warn!("disco#items for SOCKS5 proxy ({id}) failed: {e}");
    }
}

/// SOCKS5-клиент по §6.7.1-6.7.2: greeting → метод 0 → CONNECT с DST.ADDR из
/// 40 ASCII hex (длина 0x28, не 20 сырых байт) → реплай по ATYPO.
async fn s5b_socks_connect(
    stream: &mut tokio::net::TcpStream,
    dest_hex: &str,
) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream
        .write_all(&crate::xep_0065::SOCKS_GREETING)
        .await
        .map_err(|e| format!("SOCKS greeting: {e}"))?;
    let mut method = [0u8; 2];
    stream
        .read_exact(&mut method)
        .await
        .map_err(|e| format!("SOCKS method reply: {e}"))?;
    match crate::xep_0065::parse_socks_method_reply(&method) {
        Some(Ok(())) => {}
        Some(Err(code)) => return Err(format!("SOCKS method rejected (0x{code:02x})")),
        None => return Err("SOCKS method reply truncated".to_string()),
    }
    stream
        .write_all(&crate::xep_0065::socks_connect_frame(dest_hex))
        .await
        .map_err(|e| format!("SOCKS CONNECT: {e}"))?;
    // Реплай CONNECT растянут ATYPO: 05 REP RSV ATYP + адрес + порт. Статус
    // смотрим во втором байте, остальной хвост дочитываем, чтобы не оставить
    // его в потоке перед activate.
    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| format!("SOCKS CONNECT reply: {e}"))?;
    match crate::xep_0065::parse_socks_connect_reply(&head) {
        Some(Ok(())) => {}
        Some(Err(code)) => return Err(format!("SOCKS CONNECT failed (0x{code:02x})")),
        None => return Err("SOCKS CONNECT reply truncated".to_string()),
    }
    let tail = match head[3] {
        0x01 => 6,
        0x04 => 18,
        0x03 => 1,
        _ => return Err(format!("SOCKS reply: unknown ATYP 0x{:02x}", head[3])),
    };
    let mut rest = vec![0u8; tail];
    stream
        .read_exact(&mut rest)
        .await
        .map_err(|e| format!("SOCKS CONNECT reply body: {e}"))?;
    if head[3] == 0x03 {
        let mut fqdn = vec![0u8; rest[0] as usize + 2];
        stream
            .read_exact(&mut fqdn)
            .await
            .map_err(|e| format!("SOCKS CONNECT FQDN: {e}"))?;
    }
    Ok(())
}

/// Раскрыть `FT_S5B_INBOX` (default `~/Downloads/s5b`) и приготовить каталог.
/// Граница доверия: клиент пишет входящие файлы только сюда, и только когда
/// offer прошёл `FT_S5B_ACCEPT`.
fn s5b_inbox_dir() -> Result<std::path::PathBuf, String> {
    let dir = match std::env::var_os("FT_S5B_INBOX") {
        Some(raw) if !raw.is_empty() => std::path::PathBuf::from(raw),
        _ => crate::expand_tilde("~/Downloads/s5b").into(),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create inbox {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Не затирать молча: `имя.ext`, `имя.ext-1`, `имя.ext-2`…
fn s5b_unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    for n in 1u32.. {
        let candidate = dir.join(format!("{name}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

/// Initiator: мы заявитель. Ждём result'а пира (тот уже в сокете прокси),
/// затем ставим свой CONNECT с тем же DST.ADDR, а `<activate/>` уходит по
/// XMPP-потоку — НЕ по сокету: прокси-компонент живёт в c2s-потоке сервера,
/// а SOCKS-сокет после CONNECT он приостанавливает и с него не читает
/// ничего (Prosody 13; slixmpp делает так же, сокета формулировка XEP
/// §6.7.5 — dead letter, его не реализует никто). Ответ прокси приходит в
/// read-loop, тот узнаёт IQ по id `s5bact-<sid>` и будит нас. Только после
/// result'а льём файл в поток и закрываем (§6.7.3-6.7.5).
#[allow(clippy::too_many_arguments)]
async fn s5b_run_initiator(
    mut rx: mpsc::UnboundedReceiver<S5bCtl>,
    sid: String,
    peer: Jid,
    streamhosts: Vec<(String, String, u16)>,
    fallback: (String, u16),
    local_full: String,
    target_written: String,
    data: Arc<Vec<u8>>,
    event_tx: mpsc::UnboundedSender<XmppEvent>,
    cmd_tx: mpsc::UnboundedSender<XmppCommand>,
) {
    let used = match rx.recv().await {
        Some(S5bCtl::Start { used }) => used,
        Some(S5bCtl::Abort(reason)) => {
            tracing::info!("S5B {sid} aborted before CONNECT: {reason}");
            return;
        }
        Some(S5bCtl::Activated) => {
            tracing::warn!("S5B {sid}: activate result before offer result — ignoring");
            s5b_session_drop(&sid);
            return;
        }
        None => return,
    };
    let (host, port) = streamhosts
        .iter()
        .find(|(jid, _, _)| jid == &used)
        .map(|(_, h, p)| (h.clone(), *p))
        .unwrap_or_else(|| {
            tracing::warn!("S5B {sid}: peer used unknown proxy {used}, falling back to offer address");
            fallback
        });
    let dest = crate::xep_0065::dest_hash(&sid, &local_full, &target_written);
    let outcome: Result<u64, String> = async {
        let connect = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            tokio::net::TcpStream::connect((host.as_str(), port)),
        )
        .await
        .map_err(|_| format!("proxy {host}:{port} did not answer in 10s"))?
        .map_err(|e| format!("cannot reach proxy {host}:{port}: {e}"))?;
        let mut stream = connect;
        s5b_socks_connect(&mut stream, &dest).await?;
        // `<activate/>` — по XMPP-потоку, а не по SOCKS-сокету: прокси живёт
        // в c2s-потоке сервера и после CONNECT наш сокет больше не читает
        // (Prosody 13, slixmpp). Ответ придёт в read-loop, он узнает id и
        // разбудит нас — формулировка XEP про сокет никем не реализована.
        let activate = crate::xep_0065::build_activate_iq(
            &format!("s5bact-{sid}"),
            &used,
            &sid,
            &target_written,
        );
        let answer_el =
            activate
                .parse::<minidom::Element>()
                .map_err(|e| format!("cannot build activate IQ: {e}"))?;
        // §2.5: на activate — 15 секунд суммарно, но сам запрос пересылаем
        // каждые 3 с: Prosody связывает сессию только когда ОБА сокета
        // прислали CONNECT (первый он зовёт .target, второй .initiator —
        // activate проходит лишь по наличию второго), и догнанный нами
        // медленный target даёт честное «sender was not connected to the
        // proxy» — это гонка рукопожатий, а не отказ. Id не меняем: route
        // узнаёт станцию по префиксу, а прокси ответы не дедупит.
        let mut activated = false;
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut last_error = "proxy did not answer activate in 15s".to_string();
        while tokio::time::Instant::now() < deadline && !activated {
            let stanza: Stanza = Iq::try_from(answer_el.clone())
                .map_err(|e| format!("cannot build activate IQ: {e}"))?
                .into();
            cmd_tx
                .send(XmppCommand::SendStanza(stanza))
                .map_err(|_| "xmpp task gone: activate has nowhere to go".to_string())?;
            let left = deadline - tokio::time::Instant::now();
            match tokio::time::timeout(
                std::cmp::min(left, std::time::Duration::from_secs(3)),
                rx.recv(),
            )
            .await
            {
                Err(_) => continue, // переспросим
                Ok(Some(S5bCtl::Activated)) => activated = true,
                Ok(Some(S5bCtl::Abort(reason))) => {
                    let r = reason.to_lowercase();
                    let racing = r.contains("not connected")
                        || r.contains("not-allowed")
                        || r.contains("item-not-found");
                    last_error = format!("proxy refused activate: {reason}");
                    if !racing {
                        return Err(last_error);
                    }
                }
                Ok(Some(S5bCtl::Start { .. })) => {
                    return Err("offer result arrived while waiting for activate".to_string())
                }
                Ok(None) => return Err("activate channel closed".to_string()),
            }
        }
        if !activated {
            return Err(last_error);
        }
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(&data)
            .await
            .map_err(|e| format!("transfer write: {e}"))?;
        let _ = stream.shutdown().await;
        Ok(data.len() as u64)
    }
    .await;
    s5b_session_drop(&sid);
    match outcome {
        Ok(bytes) => {
            tracing::info!("S5B sent (sid={sid}, peer={peer}, bytes={bytes})");
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bSent {
                sid,
                peer,
                bytes,
            }));
        }
        Err(error) => {
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                sid: Some(sid),
                step: "socks".to_string(),
                error,
            }));
        }
    }
}

/// Responder: мы цель. Контрorder XEP'а: CONNECT к прокси идёт ДО answer'а
/// (result пир шлёт только сидя в сокете), затем ждём байты до EOF и пишем
/// в inbox с локальным капом. XMPP-ответы — через cmd_tx (`SendStanza`),
/// транспортный клиент здесь занят читательным циклом.
async fn s5b_run_responder(
    recv: S5bRecv,
    inbox: std::path::PathBuf,
    cap: u64,
    cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    event_tx: mpsc::UnboundedSender<XmppEvent>,
) {
    let S5bRecv { sid, from, to, iq_id, hosts } = recv;
    let dest = crate::xep_0065::dest_hash(&sid, &from.to_string(), &to);
    let mut chosen: Option<(String, tokio::net::TcpStream)> = None;
    let mut last_error = String::new();
    for (jid, host, port) in &hosts {
        let outcome: Result<tokio::net::TcpStream, String> = async {
            let connect = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                tokio::net::TcpStream::connect((host.as_str(), *port)),
            )
            .await
            .map_err(|_| format!("{host}:{port} silent for 10s"))?
            .map_err(|e| format!("{host}:{port}: {e}"))?;
            let mut stream = connect;
            s5b_socks_connect(&mut stream, &dest).await?;
            Ok(stream)
        }
        .await;
        match outcome {
            Ok(stream) => {
                chosen = Some((jid.clone(), stream));
                break;
            }
            Err(e) => last_error = e,
        }
    }
    let Some((used, mut stream)) = chosen else {
        // Ни один streamhost не пустил — §6.7.3 требует item-not-found, и
        // заявитель (и человек) должны увидеть причину, а не тишину.
        let detail = if last_error.is_empty() {
            "no streamhosts offered".to_string()
        } else {
            last_error
        };
        let _ = cmd_tx.send(XmppCommand::SendStanza(s5b_reject_stanza(
            iq_id,
            "item-not-found",
            Some(from),
        )));
        s5b_session_drop(&sid);
        let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
            sid: Some(sid),
            step: "socks".to_string(),
            error: format!("no proxy reachable: {detail}"),
        }));
        return;
    };
    // Пир ждёт именно result со streamhost-used (§6.7.3) — он запускает
    // свой CONNECT и activate.
    let xml = crate::xep_0065::build_offer_result_xml(&iq_id, &sid, &used, &from.to_string());
    let answer = xml
        .parse::<minidom::Element>()
        .map_err(|e| e.to_string())
        .and_then(|el| Iq::try_from(el).map_err(|e| e.to_string()));
    match answer {
        Ok(iq) => {
            if cmd_tx.send(XmppCommand::SendStanza(iq.into())).is_err() {
                s5b_session_drop(&sid);
                return;
            }
        }
        Err(e) => {
            s5b_session_drop(&sid);
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                sid: Some(sid),
                step: "offer".to_string(),
                error: format!("cannot build answer: {e}"),
            }));
            return;
        }
    }
    let path = s5b_unique_path(&inbox, &s5b_sid_filename(&sid));
    let outcome: Result<u64, String> = async {
        use tokio::io::AsyncReadExt;
        let mut file = std::fs::File::create(&path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        let mut total: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|e| format!("proxy stream read: {e}"))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > cap {
                let _ = std::fs::remove_file(&path);
                return Err(format!(
                    "incoming file exceeds local cap {cap} bytes — aborted"
                ));
            }
            use std::io::Write;
            file.write_all(&buf[..n])
                .map_err(|e| format!("inbox write: {e}"))?;
        }
        Ok(total)
    }
    .await;
    s5b_session_drop(&sid);
    match outcome {
        Ok(bytes) => {
            tracing::info!(
                "S5B received (sid={sid}, from={from}, bytes={bytes}, path={})",
                path.display()
            );
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bRecvComplete {
                sid,
                from,
                path: path.display().to_string(),
                bytes,
            }));
        }
        Err(error) => {
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                sid: Some(sid),
                step: "recv".to_string(),
                error,
            }));
        }
    }
}

/// Имя входящего файла по sid (заявитель имя не сообщает — см. `S5bRecv`).
fn s5b_sid_filename(sid: &str) -> String {
    format!("s5b-{sid}.bin")
}

/// Offer + регистрация initiator-задачи. Прокси уже известен — иначе очередь.
async fn s5b_start_offer(
    client: &mut Client,
    ft_state: &mut xep_0363::FtState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    peer: &Jid,
    filename: String,
    data: Arc<Vec<u8>>,
) {
    let Some((proxy_jid, host, port)) = ft_state.s5b_proxy.clone() else {
        let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
            sid: None,
            step: "discovery".to_string(),
            error: "no SOCKS5 proxy resolved".to_string(),
        }));
        return;
    };
    let Some(local_full) = ft_state.s5b_local_full.clone() else {
        let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
            sid: None,
            step: "discovery".to_string(),
            error: "session JID is not bound yet — try again in a moment".to_string(),
        }));
        return;
    };
    let sid = ft_state.next_s5b_sid();
    let id = format!("s5bof-{sid}");
    let target_written = peer.to_string();
    let xml = crate::xep_0065::build_offer_iq(
        &id,
        &target_written,
        &sid,
        &[(proxy_jid.clone(), host.clone(), port)],
    );
    let stanza: Stanza = match xml
        .parse::<minidom::Element>()
        .map_err(|e| e.to_string())
        .and_then(|el| Iq::try_from(el).map_err(|e| e.to_string()))
    {
        Ok(iq) => iq.into(),
        Err(e) => {
            let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
                sid: Some(sid),
                step: "offer".to_string(),
                error: format!("cannot build offer: {e}"),
            }));
            return;
        }
    };
    let rx = s5b_session_register(&sid);
    ft_state.s5b_offers.insert(
        id.clone(),
        xep_0363::PendingS5bOffer {
            sid: sid.clone(),
            peer: peer.clone(),
            target_written: target_written.clone(),
            filename: filename.clone(),
            proxy_jid: proxy_jid.clone(),
            proxy_host: host.clone(),
            proxy_port: port,
        },
    );
    if let Err(e) = client.send_stanza(stanza).await {
        ft_state.s5b_offers.remove(&id);
        s5b_session_drop(&sid);
        let _ = event_tx.send(XmppEvent::FileTransfer(FtEvent::S5bFailed {
            sid: Some(sid),
            step: "offer".to_string(),
            error: format!("cannot send offer: {e}"),
        }));
        return;
    }
    let event_tx_task = event_tx.clone();
    let streamhosts = vec![(proxy_jid.clone(), host.clone(), port)];
    tokio::spawn(s5b_run_initiator(
        rx,
        sid,
        peer.clone(),
        streamhosts,
        (host, port),
        local_full,
        target_written,
        data,
        event_tx_task,
        cmd_tx.clone(),
    ));
}

/// Исходящая отправка: есть прокси — offer сразу, нет — discovery + очередь
/// (разбор по `S5bProxyDiscovered` на транспорте). Без proxy65 на сервере
/// `/ft s5b` честно доходит до `S5bProxyNotFound`, а не молчит.
async fn s5b_send_or_queue(
    client: &mut Client,
    ft_state: &mut xep_0363::FtState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    local_jid: &str,
    peer: Jid,
    filename: String,
    data: Arc<Vec<u8>>,
) {
    if ft_state.s5b_proxy.is_some() && ft_state.s5b_local_full.is_some() {
        s5b_start_offer(client, ft_state, event_tx, cmd_tx, &peer, filename, data).await;
        return;
    }
    ft_state.s5b_queue.push((peer, filename, data));
    s5b_discover(client, ft_state, local_jid).await;
    tracing::info!("S5B: no proxy yet — send queued behind discovery");
}

/// Исходящий disco#info-зонд: проверить кандидата на feature XEP-0363.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadProbe {
    pub to: Jid,
    pub id: String,
}

/// Реакция машины discovery: кого зондировать и что показать пользователю.
#[derive(Debug, Default)]
pub(crate) struct UploadStep {
    pub out: Vec<UploadProbe>,
    pub events: Vec<FtEvent>,
}

/// Домен собственного JID'а. disco#items в поисках upload-компонента шлётся
/// именно ему (XEP-0363 §3: от `romeo@montague.tld/garden` на `montague.tld`);
/// на bare JID аккаунта сервер вернул бы пользовательские items.
pub(crate) fn upload_server(local_jid: &str) -> String {
    local_jid
        .parse::<Jid>()
        .map(|j| j.domain().to_string())
        .unwrap_or_default()
}

/// Тот же домен, но уже Stanza-JID'ом: в него и шлётся disco#items.
fn upload_server_jid(local_jid: &str) -> Option<Jid> {
    let server = upload_server(local_jid);
    if server.is_empty() {
        return None;
    }
    server.parse::<Jid>().ok()
}

/// Куда отнести ответ на IQ загрузки.
///
/// Три prefixed-id (disco#items → зонды disco#info → слот) живут в одном
/// [`xep_0363::FtState`], а обрабатываются тремя разными местами. Раньше
/// транспорт решал это на месте, читая id только у `Iq::Result` — и отказ
/// сервера не попадал ни в одну ветку (см. [`iq_route`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IqRoute {
    /// Ответ или отказ на запрос списка сервисов домена.
    UploadDiscovery { id: String },
    /// Ответ или отказ на зонд disco#info кандидата.
    UploadProbe { id: String },
    /// Ответ или отказ на запрос слота (XEP-0363 §5).
    UploadSlot { id: String },
    /// Не наша загрузка.
    Other,
}

/// Маршрут IQ-станции загрузки — чистая и полная: id читается и у результата,
/// и у отказа.
///
/// `Iq::Error` приходит с тем же id, что и запрос (RFC 6120 §8.3.1), поэтому
/// отказ — обычный ответ на тот же id. Прежний транспорт брал id только у
/// `Iq::Result`, и `<iq type='error' id='disco-items-3'>` не доходил ни до
/// [`upload_route`], ни до [`handle_ft_iq`]: поиск сервиса оставался «в полёте»
/// навсегда, а `/upload` висел на «Requesting upload slot…» без единой причины.
pub(crate) fn iq_route(iq: &Iq) -> IqRoute {
    let id = match iq {
        Iq::Result { id, .. } | Iq::Error { id, .. } => id.as_str(),
        _ => return IqRoute::Other,
    };
    if id.starts_with("disco-items-") {
        IqRoute::UploadDiscovery { id: id.to_string() }
    } else if id.starts_with("disco-upload-") {
        IqRoute::UploadProbe { id: id.to_string() }
    } else if id.starts_with("upload-") {
        IqRoute::UploadSlot { id: id.to_string() }
    } else {
        IqRoute::Other
    }
}

/// Машина поиска HTTP Upload-сервиса (XEP-0363 §3): disco#items → зонды
/// disco#info → решение. Чистая: станции возвращаются наружу, транспорт их не
/// видит — так же, как [`ibb_route`].
pub(crate) fn upload_route(
    iq: &Iq,
    ft: &mut xep_0363::FtState,
    server: &str,
) -> Option<UploadStep> {
    let (id, refusal) = match iq {
        Iq::Result { id, .. } => (id.clone(), None),
        Iq::Error { id, .. } => (id.clone(), Some(extract_iq_error_text(iq))),
        _ => return None,
    };

    if id.starts_with("disco-items-") {
        let mut step = UploadStep::default();
        ft.discovery_in_flight = false;
        ft.disco_items_id = None;
        ft.upload_probes.clear();
        ft.upload_last_error = None;

        // Список сервера — подсказка, а не приговор. Он бывает пуст (Metronome),
        // без `name` (ejabberd отдаёт sub-host одним jid'ом) или не приходит
        // вовсе: Prosody (`mod_http_file_share`) на disco#items голого домена
        // отвечает `service-unavailable`, тогда как компонент живёт на
        // `upload.<домен>` и честно отвечает на disco#info. Объявить неудачу на
        // этом отказе — значит оставить `/upload` без единой внятной причины
        // (прогон P3 на Prosody 2026-12-23 выглядел как вечное зависание).
        let mut cands = match iq {
            Iq::Result { payload: Some(el), .. } if el.is("query", xep_0363::NS_DISCO_ITEMS) => {
                xep_0363::upload_candidates(el, server)
            }
            _ => {
                ft.upload_last_error = Some(format!(
                    "{server}: {}",
                    refusal
                        .unwrap_or_else(|| "answered disco#items with something unexpected".into())
                ));
                Vec::new()
            }
        };
        if cands.is_empty() {
            cands = xep_0363::conventional_upload_candidates(server);
        }
        if cands.is_empty() {
            // Ни сервер не назвал кандидатов, ни типовые имена не собрались в
            // Jid — спросить решительно не у кого.
            let detail = ft.upload_last_error.take().unwrap_or_else(|| {
                format!("No plausible HTTP Upload component on {server}")
            });
            step.events.push(FtEvent::UploadServiceDiscoveryFailed {
                error: format!("{detail}. Set [account.upload].service explicitly."),
            });
            return Some(step);
        }
        // Кандидатов может быть несколько, и отказ одного — не неудача поиска,
        // поэтому поиск остаётся «в полёте», пока не ответят всем.
        ft.discovery_in_flight = true;
        for jid in cands {
            let probe_id = ft.next_probe_id();
            ft.upload_probes.insert(probe_id.clone(), jid.clone());
            step.out.push(UploadProbe { to: jid, id: probe_id });
        }
        return Some(step);
    }

    if id.starts_with("disco-upload-") {
        let peer = ft.upload_probes.remove(&id)?;
        let mut step = UploadStep::default();
        match refusal {
            Some(reason) => ft.upload_last_error = Some(format!("{peer}: {reason}")),
            None => {
                if let Iq::Result { payload: Some(query), .. } = iq {
                    if query.is("query", xep_0363::NS_DISCO_INFO) {
                        if xep_0363::is_http_upload_service(query) {
                            ft.max_file_size = query
                                .children()
                                .find(|c| c.is("x", "jabber:x:data"))
                                .and_then(xep_0363::parse_max_file_size);
                            ft.upload_service = Some(peer.to_string());
                            ft.upload_probes.clear();
                            ft.upload_last_error = None;
                            ft.discovery_in_flight = false;
                            step.events.push(FtEvent::UploadServiceDiscovered {
                                service: peer.to_string(),
                                max_file_size: ft.max_file_size,
                            });
                            return Some(step);
                        }
                        ft.upload_last_error = Some(format!(
                            "{peer} does not advertise urn:xmpp:http:upload:0"
                        ));
                    }
                }
            }
        }
        // Кандидат отклонён. Неудачей это становится только когда спрашивать
        // больше некого — прежняя машина объявляла неудачу на первом же
        // неподходящем ответе.
        if ft.upload_probes.is_empty() {
            ft.discovery_in_flight = false;
            let detail = ft.upload_last_error
                .take()
                .unwrap_or_else(|| "no usable answer".to_string());
            step.events.push(FtEvent::UploadServiceDiscoveryFailed {
                error: format!(
                    "No HTTP Upload service among the candidates we asked — {detail}. \
                     Set [account.upload].service explicitly."
                ),
            });
        }
        return Some(step);
    }

    None
}

/// Однотипный disco#get (`disco#info`/`disco#items`): станция собирается,
/// уходит, а ошибка возвращается текстом — дальше её только логируют.
async fn send_disco_get(
    client: &mut Client,
    to: Jid,
    id: String,
    ns: &str,
) -> Result<(), String> {
    let query_el = minidom::Element::builder("query", ns).build();
    let header = IqHeader {
        from: None,
        to: Some(to),
        id,
    };
    client
        .send_stanza(Iq::assemble(header, IqPayload::Get(query_el)).into())
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Зонд disco#info одному кандидату (XEP-0363 §3). Зонд регистрируется в
/// машине, чтобы та узнала ответ; не отправился — снимается, иначе поиск
/// навсегда останется «в полёте».
async fn probe_upload_candidate(
    client: &mut Client,
    ft_state: &mut xep_0363::FtState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    jid: Jid,
) {
    let probe_id = ft_state.next_probe_id();
    ft_state.upload_probes.insert(probe_id.clone(), jid.clone());
    ft_state.discovery_in_flight = true;
    let sent =
        send_disco_get(client, jid.clone(), probe_id.clone(), xep_0363::NS_DISCO_INFO).await;
    if let Err(e) = sent {
        tracing::warn!("disco#info upload probe for {jid} failed: {e}");
        ft_state.upload_probes.remove(&probe_id);
        if ft_state.upload_probes.is_empty() {
            ft_state.discovery_in_flight = false;
            let _ = event_tx.send(XmppEvent::FileTransfer(
                FtEvent::UploadServiceDiscoveryFailed {
                    error: format!("Failed to ask {jid} about HTTP Upload: {e}"),
                },
            ));
        }
    }
}

///
/// Авто-discovery HTTP Upload сервиса при Online (resumed: false).
///
/// Сервис явно задан в конфиге — зондируем его disco#info: пользовательская
/// рука не гарантирует, что по указанному JID'е живёт upload (XEP-0363 §3).
/// Иначе — disco#items у домена сервера (у bare JID'а аккаунта сервер вернул бы
/// пользовательские items), а дальше рулит машина [`upload_route`].
async fn discover_upload_service(
    client: &mut Client,
    account: &crate::config::AccountConfig,
    ft_state: &mut xep_0363::FtState,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) {
    if let Some(ref service) = account.upload.service {
        match service.parse::<Jid>() {
            Ok(jid) => probe_upload_candidate(client, ft_state, event_tx, jid).await,
            Err(e) => tracing::warn!("Ignoring [account.upload].service '{service}': {e}"),
        }
        return;
    }

    let target = match upload_server_jid(&account.jid) {
        Some(j) => j,
        None => {
            tracing::warn!(
                "Cannot derive server domain from '{}' for upload discovery",
                account.jid
            );
            return;
        }
    };
    if ft_state.discovery_in_flight || ft_state.upload_service.is_some() {
        return;
    }
    ft_state.discovery_in_flight = true;
    let items_id = format!("disco-items-{}",
        PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    ft_state.disco_items_id = Some(items_id.clone());
    if let Err(e) = send_disco_get(client, target, items_id, xep_0363::NS_DISCO_ITEMS).await {
        ft_state.discovery_in_flight = false;
        ft_state.disco_items_id = None;
        tracing::warn!("disco#items for upload service failed: {e}");
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MamConfig, NetworkConfig, TlsPolicy};
    use std::str::FromStr;
    use tempfile::TempDir;

    /// Создать mock-историю для тестов (фактически не используется,
    /// но нужно для передачи в XmppClient::spawn).
    fn mock_history() -> (Arc<Mutex<History>>, TempDir) {
        let dir = TempDir::with_prefix("xmpp-tui-test-history-").unwrap();
        let history = History::open_at(dir.path()).expect("test history");
        (Arc::new(Mutex::new(history)), dir)
    }

    // -----------------------------------------------------------------------
    // default_jid
    // -----------------------------------------------------------------------

    #[test]
    fn test_default_jid_is_valid() {
        let jid = default_jid();
        assert_eq!(jid.to_string(), "unknown@invalid");
    }

    #[test]
    fn test_default_jid_has_no_resource() {
        let jid = default_jid();
        assert!(jid.resource().is_none());
    }

    // -----------------------------------------------------------------------
    // XmppEvent / XmppCommand — отладка и Send
    // -----------------------------------------------------------------------

    #[test]
    fn test_xmpp_event_debug() {
        let ev = XmppEvent::Connected { jid: "test@example".into() };
        let debug = format!("{ev:?}");
        assert!(debug.contains("Connected"));
        assert!(debug.contains("test@example"));
    }

    #[test]
    fn test_xmpp_event_disconnected_debug() {
        let ev = XmppEvent::Disconnected("bye".into());
        let debug = format!("{ev:?}");
        assert!(debug.contains("Disconnected"));
        assert!(debug.contains("bye"));
    }

    #[test]
    fn test_xmpp_event_error_debug() {
        let ev = XmppEvent::Error("something broke".into());
        let debug = format!("{ev:?}");
        assert!(debug.contains("Error"));
        assert!(debug.contains("something broke"));
    }

    #[test]
    fn test_xmpp_command_debug() {
        let to = BareJid::from_str("friend@example.org")
            .expect("valid JID");
        let to: Jid = Jid::from(to);
        let cmd = XmppCommand::SendMessage {
            to: to.clone(),
            body: "hello".into(),
            groupchat: false,
            id: None,
        };
        let debug = format!("{cmd:?}");
        assert!(debug.contains("SendMessage"));
        assert!(debug.contains("friend@example.org"));
        assert!(debug.contains("hello"));
    }

    #[test]
    fn test_xmpp_command_disconnect_debug() {
        let cmd = XmppCommand::Disconnect;
        let debug = format!("{cmd:?}");
        assert!(debug.contains("Disconnect"));
    }

    // Проверка Send (compile-time)
    fn assert_send<T: Send>() {}
    #[test]
    fn test_xmpp_event_is_send() {
        assert_send::<XmppEvent>();
    }
    #[test]
    fn test_xmpp_command_is_send() {
        assert_send::<XmppCommand>();
    }

    // -----------------------------------------------------------------------
    // Debug formatting for new types
    // -----------------------------------------------------------------------

    #[test]
    fn test_xmpp_command_join_debug() {
        let cmd = XmppCommand::JoinRoom {
            room: "room@conference.t".into(),
            nick: Some("test".into()),
        };
        let s = format!("{cmd:?}");
        assert!(s.contains("JoinRoom"));
        assert!(s.contains("room@conference.t"));
    }

    /// Ник комнаты: названный в команде важнее конфига, конфиг важнее логина
    /// аккаунта, логин важнее аварийного литерала; пустой (или из одних
    /// пробелов) — всё равно что не названный. Прежний порядок был «литерал
    /// вместо конфига»: `account.nick` не читал никто.
    #[test]
    fn test_the_join_nick_prefers_the_command_then_the_config() {
        assert_eq!(resolve_muc_nick(Some("bob"), None, Some("sss"), None), "bob");
        assert_eq!(resolve_muc_nick(None, None, Some("sss"), None), "sss");
        assert_eq!(resolve_muc_nick(None, None, None, None), DEFAULT_MUC_NICK);
        assert_eq!(resolve_muc_nick(Some("   "), None, Some("sss"), None), "sss");
        assert_eq!(resolve_muc_nick(Some(""), Some(""), None, None), DEFAULT_MUC_NICK);
    }

    /// Ни команды, ни закладки — ником становится логин аккаунта: «xmpp-tui»
    /// в комнате опознаётся как бот, а логин — то имя, под которым человека
    /// знают его собственные контакты. Логин важнее `[account] nick`: тот
    /// перебивал даже логин, когда в конфиге оставался экземпляровский ник.
    #[test]
    fn test_ник_комнаты_берётся_из_локал_части_когда_ник_не_задан() {
        assert_eq!(resolve_muc_nick(None, None, None, Some("sss")), "sss");
        assert_eq!(
            resolve_muc_nick(Some("  "), Some("  "), None, Some("sss")),
            "sss",
            "пробельный ник в команде или конфиге — то же, что не задан"
        );
        assert_eq!(
            resolve_muc_nick(None, None, Some("sss"), Some("bob")),
            "bob",
            "логин перебивает [account] nick: без закладки берём login-часть JID"
        );
    }

    /// Голый домен, `@host` и мусор локал-части не дают: с пустым ником
    /// `{room}/` в JID не разбирается, а вход «ник из ничего» был бы отказом
    /// сервера без объяснения причины.
    #[test]
    fn test_доменный_jid_без_локал_части_не_рождает_пустой_ник() {
        assert_eq!(jid_localpart("example.org"), None, "голый домен");
        assert_eq!(jid_localpart("@host"), None, "пустая локал-часть");
        assert_eq!(jid_localpart("sss@"), Some("sss"), "домен пуст, логин есть");
        assert_eq!(jid_localpart("   "), None, "пробелы — не логин");
        assert_eq!(jid_localpart(""), None, "пустая строка — не логин");
        assert_eq!(
            resolve_muc_nick(None, None, None, jid_localpart("example.org")),
            DEFAULT_MUC_NICK,
            "без локал-части остаётся аварийный ник"
        );
    }

    /// Локал-часть вырезается из адреса: ресурс и хост в ник попадать не
    /// должны, а пробелы по краям режутся — с ними станция не соберётся.
    #[test]
    fn test_локал_часть_срезается_и_не_несёт_ни_ресурса_ни_хоста() {
        assert_eq!(jid_localpart("sss@dark-alexandr.net"), Some("sss"));
        assert_eq!(jid_localpart("sss@host/laptop"), Some("sss"));
        assert_eq!(jid_localpart(" sss @host"), Some("sss"));
        assert_eq!(
            jid_localpart("miranda-ng@conference.jabber.ru"),
            Some("miranda-ng")
        );
    }

    /// Ник из закладки важнее ника аккаунта: закладка — намерение про
    /// конкретную комнату (её же мы и публикуем, приняв ник от сервера), а
    /// `[account] nick` — намерение про все сразу. Раньше закладку при входе
    /// не спрашивали вовсе: `/join room@conf` шёл под ником аккаунта, и
    /// комната, где человек закреплён за другим ником, отбивала вход.
    #[test]
    fn test_ник_из_закладки_важнее_ника_аккаунта_но_не_важнее_команды() {
        assert_eq!(
            resolve_muc_nick(None, Some("bob"), Some("sss"), Some("sss")),
            "bob",
            "закладка комнаты перебивает [account] nick и логин"
        );
        assert_eq!(
            resolve_muc_nick(Some("zed"), Some("bob"), Some("sss"), None),
            "zed",
            "названный в команде ник по-прежнему первый"
        );
        assert_eq!(
            resolve_muc_nick(None, None, Some("sss"), Some("bob")),
            "bob",
            "закладка без ника не выдумывает его и уступает логину"
        );
        assert_eq!(
            resolve_muc_nick(None, Some("   "), Some("sss"), None),
            "sss",
            "пробельный ник закладки — то же, что пустой"
        );
    }


    #[test]
    fn test_xmpp_command_leave_debug() {
        let cmd = XmppCommand::LeaveRoom {
            room: "room@conference.t".into(),
        };
        let s = format!("{cmd:?}");
        assert!(s.contains("LeaveRoom"));
    }

    #[test]
    fn test_xmpp_event_room_message_debug() {
        let ev = XmppEvent::RoomMessage {
            room: "room@c.t".into(),
            nick: "nick".into(),
            body: "hello".into(),
            stamp: None,
        };
        let s = format!("{ev:?}");
        assert!(s.contains("RoomMessage"));
    }

    #[test]
    fn test_xmpp_event_room_presence_debug() {
        let ev = XmppEvent::RoomPresence {
            room: "room@c.t".into(),
            nick: "nick".into(),
            available: true,
            jid: Some("real@example.org".into()),
            affiliation: Some("member".into()),
            role: Some("moderator".into()),
            show: None,
        };
        let s = format!("{ev:?}");
        assert!(s.contains("RoomPresence"));
        assert!(s.contains("member"), "affiliation should survive into Debug");
    }

    // -----------------------------------------------------------------------
    // split_muc_from
    // -----------------------------------------------------------------------

    #[test]
    fn test_split_muc_from_with_resource() {
        let jid = Jid::from_str("room@conference.test/nick123").unwrap();
        let (room, nick) = split_muc_from(&jid);
        assert_eq!(room, "room@conference.test");
        assert_eq!(nick, "nick123");
    }

    #[test]
    fn test_split_muc_from_no_resource() {
        let jid = Jid::from_str("room@conference.test").unwrap();
        let (room, nick) = split_muc_from(&jid);
        assert_eq!(room, "room@conference.test");
        assert_eq!(nick, "?");  // fallback
    }

    // -----------------------------------------------------------------------
    // MUC: опознание присутствия и разбор muc#user (XEP-0045)
    // -----------------------------------------------------------------------

    fn joined(rooms: &[&str]) -> HashSet<BareJid> {
        rooms.iter().map(|r| BareJid::from_str(r).unwrap()).collect()
    }

    fn presence_from_xml(xml: &str) -> Presence {
        let elem: minidom::Element = xml.parse().expect("valid presence XML");
        match Stanza::try_from(elem).expect("valid presence stanza") {
            Stanza::Presence(p) => p,
            _ => panic!("ожидался <presence/>"),
        }
    }

    #[test]
    fn test_presence_is_muc_by_payload() {
        // Комната, в которую мы не входили этой сессией (в неё зашёл другой
        // клиент, либо reconnect), зато сервер приложил muc#user.
        let from = Jid::from_str("room@conference.test/nick").unwrap();
        assert!(presence_is_muc(&from, true, &joined(&[])));
    }

    #[test]
    fn test_presence_is_muc_by_known_room() {
        // Вещание без нагрузки — всё ещё из комнаты, где мы состоим.
        let from = Jid::from_str("room@conference.test/nick").unwrap();
        assert!(presence_is_muc(&from, false, &joined(&["room@conference.test"])));
    }

    #[test]
    fn test_device_presence_is_not_muc() {
        // Regression: раньше признак был «есть ресурс», и presence девайса
        // обычного контакта записывался в выдуманную комнату
        // contact@example.org с участником mobile.
        let from = Jid::from_str("contact@example.org/mobile").unwrap();
        assert!(!presence_is_muc(&from, false, &joined(&[])));
        assert!(!presence_is_muc(&from, false, &joined(&["room@conference.test"])));
    }

    #[test]
    fn test_bare_room_jid_is_not_occupant_presence() {
        // Presence от головы комнаты (смена темы) — не присутствие участника.
        let from = Jid::from_str("room@conference.test").unwrap();
        assert!(!presence_is_muc(&from, true, &joined(&["room@conference.test"])));
    }

    #[test]
    fn test_muc_join_presence_targets_the_occupant_jid_with_muc_payload() {
        // Вход (XEP-0045 §7.2.1): availability на `room/ник` плюс `<x xmlns='muc'/>`.
        let pres = muc_join_presence(Jid::from_str("room@conf.test/bob").unwrap());
        assert_eq!(
            pres.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("room@conf.test/bob"),
            "вход адресуется occupant JID, иначе сервис не поймёт, каким ником нас звать"
        );
        assert_eq!(pres.type_, PresenceType::None);
        assert!(
            pres.payloads
                .iter()
                .any(|p| p.is("x", "http://jabber.org/protocol/muc")),
            "без нагрузки `muc` станция — обычный presence контакта, а не вход"
        );
    }

    #[test]
    fn test_nick_change_presence_carries_no_muc_payload() {
        // XEP-0045 §7.6: смена ника — обычная presence на новый occupant JID.
        // С `<x xmlns='muc'/>` сервис прочтёт станцию как повторный вход и
        // ответит 409 на собственный же ник.
        let pres = nick_change_presence(Jid::from_str("room@conf.test/hacker").unwrap());
        assert_eq!(
            pres.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("room@conf.test/hacker"),
            "ник меняется адресацией, а не телом станции"
        );
        assert_eq!(pres.type_, PresenceType::None);
        assert!(
            pres.payloads.is_empty(),
            "нагрузка `muc` превратила бы смену ника в повторный вход: {:?}",
            pres.payloads
        );
    }

    #[test]
    fn test_the_self_presence_with_110_publishes_our_nick() {
        // Код 110 стоит только в presence'е, адресованной нам (XEP-0045
        // §7.2.2): это единственное сообщение сервиса «ты в комнате под этим
        // именем», поэтому ник объявляет сервер, а не наша гипотеза.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/hacker'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' role='participant'/>
                   <status code='110'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/hacker").unwrap();
        match own_nick_event(&pres, &from) {
            Some(XmppEvent::RoomNick { room, nick }) => {
                assert_eq!(
                    (room.as_str(), nick.as_str()),
                    ("room@conf.test", "hacker"),
                    "ник берётся из resource станции, которой сервер нас представил"
                );
            }
            other => panic!("ожидался RoomNick, получено {other:?}"),
        }
    }

    #[test]
    fn test_another_occupant_presence_never_claims_our_nick() {
        // Без 110 это чужое присутствие, кем бы мы в нём ни были названы.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/alice'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' role='participant'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/alice").unwrap();
        assert!(own_nick_event(&pres, &from).is_none());
    }

    #[test]
    fn test_the_303_self_presence_does_not_publish_the_old_nick() {
        // При смене ника сервис шлёт `unavailable` от СТАРОГО ника с кодами
        // 303 и 110. Resource здесь — имя, под которым нас больше нет:
        // опубликовать его значило бы откатить ник назад ровно в тот момент,
        // когда сервер его меняет.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/thirdwitch' type='unavailable'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' nick='oldhag' role='participant'/>
                   <status code='303'/>
                   <status code='110'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/thirdwitch").unwrap();
        assert!(
            own_nick_event(&pres, &from).is_none(),
            "уход старого ника — не имя, под которым мы стоим"
        );
    }

    #[test]
    fn test_a_nick_modified_by_the_service_is_the_one_we_adopt() {
        // Коды 110 + 210 (XEP-0045 §7.6): сервис сам поправил ник, например
        // привёл его к нижнему регистру. Истина — resource приехавшей станции,
        // а не то, о чём мы просили.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/oldhag'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' role='participant'/>
                   <status code='110'/>
                   <status code='210'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/oldhag").unwrap();
        match own_nick_event(&pres, &from) {
            Some(XmppEvent::RoomNick { nick, .. }) => {
                assert_eq!(nick, "oldhag", "исправленный сервером ник и есть наш");
            }
            other => panic!("ожидался RoomNick, получено {other:?}"),
        }
    }

    #[test]
    fn test_the_refusal_names_the_room_the_nick_and_the_reason() {
        // Отказ приходит от нашего же occupant JID (XEP-0045 §7.6, пример 52):
        // resource станции и есть отвергнутое имя, отдельного состояния «какой
        // ник мы просили» не нужно.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/sss' type='error'>
                 <error type='cancel'>
                   <conflict xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
                   <text xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'>Nickname already in use</text>
                 </error>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/sss").unwrap();
        match refused_nick_event(&pres, &from, &joined(&["room@conf.test"])) {
            Some(r) => {
                assert_eq!(r.room, "room@conf.test");
                assert_eq!(r.nick, "sss");
                assert_eq!(r.condition, "conflict", "по условию решаем, повторять ли");
                assert_eq!(
                    r.reason, "conflict: Nickname already in use",
                    "условие и серверное пояснение едут в одно человекочитаемое поле"
                );
            }
            other => panic!("ожидался отказ, получено {other:?}"),
        }
    }

    #[test]
    fn test_a_presence_error_from_a_contact_is_not_a_nick_refusal() {
        // Отказ на presence девайса контакта к MUC отношения не имеет.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='friend@example.org/laptop' type='error'>
                 <error type='cancel'>
                   <service-unavailable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
                 </error>
               </presence>"#,
        );
        let from = Jid::from_str("friend@example.org/laptop").unwrap();
        assert!(refused_nick_event(&pres, &from, &joined(&[])).is_none());
    }

    #[test]
    fn test_a_refusal_from_a_room_we_are_not_in_stays_with_the_roster() {
        // Без членства мы не отправляли в комнату ни входа, ни смены ника —
        // станцию разбирает общий путь presence (буфер статуса).
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/sss' type='error'>
                 <error type='cancel'>
                   <conflict xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>
                 </error>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/sss").unwrap();
        assert!(refused_nick_event(&pres, &from, &joined(&[])).is_none());
    }

    #[test]
    fn test_the_retry_ladder_appends_to_the_original_nick() {
        // Второй отказ приходит уже от `sss2`; наивный перебор по отвергнутому
        // имени породил бы `sss22`, поэтому суффикс лепится к исходной базе.
        let room = BareJid::from_str("room@conf.test").unwrap();
        let mut states = std::collections::HashMap::new();
        states.insert(room.clone(), NickState::default());
        assert_eq!(
            next_nick_attempt(&mut states, &room, "sss", "conflict").map(|(n, _)| n),
            Some("sss2".to_string()),
            "первая попытка — базовое имя с двойкой"
        );
        assert_eq!(
            next_nick_attempt(&mut states, &room, "sss2", "conflict").map(|(n, _)| n),
            Some("sss3".to_string())
        );
    }

    #[test]
    fn test_the_retry_ladder_gives_up_after_five_attempts() {
        // Перебор ограничен: сервер, где занято полдесятка имён, не должен
        // вынуждать нас стучаться в него бесконечно.
        let room = BareJid::from_str("room@conf.test").unwrap();
        let mut states = std::collections::HashMap::new();
        states.insert(room.clone(), NickState::default());
        let tried: Vec<String> = (0..8)
            .filter_map(|_| next_nick_attempt(&mut states, &room, "sss", "conflict"))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            tried,
            vec!["sss2", "sss3", "sss4", "sss5", "sss6"],
            "после лимита попыток обязано наступить тишина"
        );
    }

    #[test]
    fn test_a_locked_roomnick_gets_no_retry() {
        // `not-acceptable` (XEP-0045 §7.6): ник предписан аффилиацией, и
        // сервис отвергнет любое другое имя — перебор только мешает.
        let room = BareJid::from_str("room@conf.test").unwrap();
        let mut states = std::collections::HashMap::new();
        states.insert(room.clone(), NickState::default());
        assert_eq!(next_nick_attempt(&mut states, &room, "sss", "not-acceptable"), None);
        assert_eq!(states[&room].sent, 0, "не потраченные попытки не считаются");
    }

    #[test]
    fn test_a_stale_ladder_restarts_from_the_nick_the_server_refused() {
        // Счётчик переживает удачный вход и `/nick`. Если отвергнуто имя, не
        // похожее ни на базу, ни на следующий шаг лестницы, лестница устарела.
        let room = BareJid::from_str("room@conf.test").unwrap();
        let mut states = std::collections::HashMap::new();
        states.insert(
            room.clone(),
            NickState { entered: true, base: "sss".into(), sent: 2 },
        );
        assert_eq!(
            next_nick_attempt(&mut states, &room, "boss", "conflict"),
            Some(("boss2".to_string(), false))
        );
    }

    #[test]
    fn test_a_refusal_outside_the_room_retries_by_entering_again() {
        // Пока сервер не подтвердил вход (код 110), нас в комнате нет:
        // повторять надо станцией входа с `<x xmlns='muc'/>`, а не сменой ника
        // (XEP-0045 §7.2.1 против §7.6).
        let room = BareJid::from_str("room@conf.test").unwrap();
        let mut states = std::collections::HashMap::new();
        states.insert(room.clone(), NickState::default());
        assert_eq!(
            next_nick_attempt(&mut states, &room, "sss", "conflict"),
            Some(("sss2".to_string(), true)),
            "входа не было — повторяем вход"
        );

        let mut inside = std::collections::HashMap::new();
        inside.insert(
            room.clone(),
            NickState { entered: true, base: "sss".into(), sent: 0 },
        );
        assert_eq!(
            next_nick_attempt(&mut inside, &room, "sss", "conflict"),
            Some(("sss2".to_string(), false)),
            "мы в комнате — это смена ника"
        );
    }

    /// Станция переименования (XEP-0045 §7.6): `unavailable` от прежнего ника,
    /// код 303 и новый ник в `item/@nick`.
    const RENAME_303: &str = r#"<presence xmlns='jabber:client' from='room@conf.test/thirdwitch' type='unavailable'>
         <x xmlns='http://jabber.org/protocol/muc#user'>
           <item nick='oldhag' affiliation='member' role='participant'/>
           <status code='303'/>
         </x>
       </presence>"#;

    #[test]
    fn test_the_303_station_names_both_nicks_of_the_rename() {
        let pres = presence_from_xml(RENAME_303);
        let from = Jid::from_str("room@conf.test/thirdwitch").unwrap();
        assert_eq!(
            occupant_rename(&pres, &from),
            Some((
                "room@conf.test".to_string(),
                "thirdwitch".to_string(),
                "oldhag".to_string()
            )),
            "прежний ник — в resource станции, новый — в item/@nick"
        );
    }

    #[test]
    fn test_an_ordinary_leave_is_not_a_rename() {
        // Серверы кладут `item/@nick` и в обычные станции (уход, смена
        // аффилиации). Без кода 303 это уход, каким бы именем станция ни была
        // подписана — иначе список участников переименовывался бы молча.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/alice' type='unavailable'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item nick='someone' affiliation='member' role='none'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/alice").unwrap();
        assert!(
            occupant_rename(&pres, &from).is_none(),
            "без кода 303 это уход, и список должен это отразить"
        );
    }

    #[test]
    fn test_a_303_without_the_new_nick_is_a_leave_after_all() {
        // Новый ник сервер обязан прислать в `item/@nick`. Без него
        // переименовывать нечего, и станция уезжает обычным путём: потеря
        // участника честнее, чем выдуманное имя.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/alice' type='unavailable'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' role='participant'/>
                   <status code='303'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/alice").unwrap();
        assert!(occupant_rename(&pres, &from).is_none());
    }

    #[test]
    fn test_an_available_303_is_not_a_rename() {
        // 303 приходит станцией `unavailable`; `availability` с таким кодом —
        // уже новое присутствие, а не прощание со старым именем.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/oldhag'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item nick='thirdwitch' affiliation='member' role='participant'/>
                   <status code='303'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/oldhag").unwrap();
        assert!(occupant_rename(&pres, &from).is_none());
    }

    #[test]
    fn test_the_rename_outranks_the_leave_in_the_dispatch() {
        // 303-станция — не уход: обычная обработка выкинула бы участника из
        // списка, а следующая availability вернула бы его в конец.
        let pres = presence_from_xml(RENAME_303);
        let from = Jid::from_str("room@conf.test/thirdwitch").unwrap();
        match room_presence_signal(&pres, &from, &joined(&["room@conf.test"])) {
            Some(XmppEvent::RoomOccupantRenamed {
                room,
                old_nick,
                new_nick,
            }) => {
                assert_eq!(
                    (room.as_str(), old_nick.as_str(), new_nick.as_str()),
                    ("room@conf.test", "thirdwitch", "oldhag")
                );
            }
            other => panic!(
                "ожидался Rename, получено {other:?} — станция 303 ушла в путь ухода"
            ),
        }
    }

    #[test]
    fn test_a_plain_leave_still_routes_as_presence() {
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conf.test/alice' type='unavailable'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item affiliation='member' role='none'/>
                 </x>
               </presence>"#,
        );
        let from = Jid::from_str("room@conf.test/alice").unwrap();
        assert!(
            matches!(
                room_presence_signal(&pres, &from, &joined(&["room@conf.test"])),
                Some(XmppEvent::RoomPresence {
                    available: false,
                    ..
                })
            ),
            "обычный уход не надо перехватывать"
        );
    }

    #[test]
    fn test_presence_show_name_keeps_the_protocol_word() {
        // Список участников говорит словами протокола, а не `Debug`
        // перечисления: «Dnd» человек не прочитает.
        let dnd = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'>
                 <show>dnd</show>
               </presence>"#,
        );
        assert_eq!(presence_show_name(&dnd), Some("dnd"));
        let chat = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'>
                 <show>chat</show>
               </presence>"#,
        );
        assert_eq!(presence_show_name(&chat), Some("chat"));
        // Станция без `<show/>` — обычная доступность, а не «статус неизвестен».
        let plain = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'/>"#,
        );
        assert_eq!(presence_show_name(&plain), None);
    }

    #[test]
    fn test_room_presence_event_carries_availability_and_item() {
        // Разбор комнатного presence'а в событие — один шов: через него гоняем
        // и нагрузку `muc#user`, и доступность, а не проверяем их по отдельности.
        let joined = joined(&["room@conference.test"]);
        let from = Jid::from_str("room@conference.test/oldhag").unwrap();
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/oldhag'>
                 <show>xa</show>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item jid='oldhag@example.org' affiliation='member' role='participant'/>
                 </x>
               </presence>"#,
        );
        match room_presence_event(&pres, &from, &joined) {
            Some(XmppEvent::RoomPresence {
                room,
                nick,
                available,
                jid,
                affiliation,
                role,
                show,
            }) => {
                assert_eq!(room, "room@conference.test");
                assert_eq!(nick, "oldhag");
                assert!(available, "станция без type='unavailable' — вход");
                assert_eq!(jid.as_deref(), Some("oldhag@example.org"));
                assert_eq!(affiliation.as_deref(), Some("member"));
                assert_eq!(role.as_deref(), Some("participant"));
                assert_eq!(show.as_deref(), Some("xa"));
            }
            other => panic!("ожидался RoomPresence, получено {other:?}"),
        }
    }

    #[test]
    fn test_room_presence_event_leaves_foreign_device_to_roster() {
        // Presence девайса обычного контакта — не событие комнаты: и `show`, и
        // вся станция должны доехать до ростера, а не осесть в выдуманной
        // комнате с участником `mobile`.
        let joined = joined(&["room@conference.test"]);
        let from = Jid::from_str("contact@example.org/mobile").unwrap();
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='contact@example.org/mobile'>
                 <show>dnd</show>
               </presence>"#,
        );
        assert!(room_presence_event(&pres, &from, &joined).is_none());
    }

    #[test]
    fn test_extract_muc_item_reads_item_attributes() {
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item jid='real@example.org' affiliation='member' role='moderator'/>
                   <status code='110'/>
                 </x>
               </presence>"#);
        assert_eq!(
            extract_muc_item(&pres),
            Some((
                Some("real@example.org".into()),
                Some("member".into()),
                Some("moderator".into()),
            )),
        );
    }

    #[test]
    fn test_extract_muc_item_no_payload_is_none() {
        let pres = presence_from_xml(
            "<presence xmlns='jabber:client' from='contact@example.org/mobile'/>");
        assert_eq!(extract_muc_item(&pres), None);
    }

    #[test]
    fn test_extract_muc_item_payload_without_item() {
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <status code='201'/>
                 </x>
               </presence>"#);
        assert_eq!(extract_muc_item(&pres), Some((None, None, None)));
    }

    #[test]
    fn test_extract_muc_item_survives_unparsable_item_jid() {
        // Типизированный MucUser::try_from упал бы на всём элементе из-за
        // битого item/@jid — вместе с affiliation, который тут и нужен.
        let pres = presence_from_xml(
            r#"<presence xmlns='jabber:client' from='room@conference.test/nick'>
                 <x xmlns='http://jabber.org/protocol/muc#user'>
                   <item jid='это не jid' affiliation='owner' role='participant'/>
                 </x>
               </presence>"#);
        assert_eq!(
            extract_muc_item(&pres),
            Some((
                Some("это не jid".into()),
                Some("owner".into()),
                Some("participant".into()),
            )),
        );
    }

    // -----------------------------------------------------------------------
    // extract_mam_forwarded
    // -----------------------------------------------------------------------

    /// Разобрать `<message/>` из XML: тесты проверяют разбор разметки, а не
    /// удобство конструктора `Message::new`.
    fn message_from_xml(xml: &str) -> Message {
        let elem: minidom::Element = xml.parse().expect("valid message XML");
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem)
            .expect("valid Stanza from message XML");
        Message::try_from(stanza).expect("valid Message from message XML")
    }

    /// Построить MAM-сообщение-обёртку для тестов.
    fn make_mam_message(
        from: &str,
        inner_from: &str,
        inner_type: &str,
        body: &str,
    ) -> Message {
        // Собираем XML через строки, чтобы обойти ограничения minidom builder
        let xml = format!(
            r#"<message xmlns='jabber:client' from='{from}' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='test-mam-id'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>
      <message xmlns='jabber:client' from='{inner_from}' type='{inner_type}'>
        <body>{body}</body>
      </message>
    </forwarded>
  </result>
</message>"#
        );
        let elem: minidom::Element = xml.parse().expect("valid MAM XML");
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem)
            .expect("valid Stanza from MAM XML");
        Message::try_from(stanza).expect("valid Message from MAM XML")
    }

    #[test]
    fn test_extract_mam_forwarded_1to1() {
        let msg = make_mam_message(
            "server@example.org",
            "alice@example.org/resource",
            "chat",
            "Hello from MAM!",
        );
        let result = extract_mam_forwarded(&msg).expect("should extract forwarded");
        let Archived { from, type_, body, stamp, .. } = result;
        assert_eq!(from.to_string(), "alice@example.org/resource");
        assert_eq!(type_, xmpp_parsers::message::MessageType::Chat);
        assert_eq!(body, "Hello from MAM!");
        assert_eq!(stamp, Some(1577836800), "delay stamp should be 2020-01-01T00:00:00Z unix");
    }

    #[test]
    fn test_extract_mam_forwarded_muc() {
        let msg = make_mam_message(
            "room@conference.test",
            "room@conference.test/nick123",
            "groupchat",
            "MUC MAM message",
        );
        let result = extract_mam_forwarded(&msg).expect("should extract MUC MAM");
        let Archived { from, type_, body, stamp, .. } = result;
        assert_eq!(from.to_string(), "room@conference.test/nick123");
        assert_eq!(type_, xmpp_parsers::message::MessageType::Groupchat);
        assert_eq!(body, "MUC MAM message");
        assert_eq!(stamp, Some(1577836800), "delay stamp should be extracted");
    }

    #[test]
    fn test_extract_mam_forwarded_regular_message() {
        // Обычное сообщение без MAM-обёртки — должно вернуть None
        let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
        let mut plain_msg = Message::new(Some(from));
        plain_msg.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "hello".into(),
        );
        assert!(extract_mam_forwarded(&plain_msg).is_none(),
            "regular message should not be detected as MAM");
    }

    #[test]
    fn test_extract_mam_forwarded_no_delay() {
        // MAM-сообщение без delay-элемента — stamp = None
        let xml = r#"<message xmlns='jabber:client' from='server' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='no-delay'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' from='alice@test' type='chat'>
        <body>hi</body>
      </message>
    </forwarded>
  </result>
</message>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        let result = extract_mam_forwarded(&msg).expect("should extract without delay");
        let Archived { stamp, .. } = result;
        assert!(stamp.is_none(), "no delay element means no stamp");
    }

    /// Станция смены темы (XEP-0045 §8.1): адресат — комната, `type=groupchat`,
    /// `<subject/>` задан, `<body/>` нет. С телом сервер разослал бы тему как
    /// обычную реплику.
    #[test]
    fn test_room_topic_message_shape() {
        let msg = room_topic_message("room@conference.test", "Вечер Rust")
            .expect("комнатный JID валиден");
        assert_eq!(
            msg.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("room@conference.test"),
            "тема уходит на адрес комнаты, а не на чей-то ресурс"
        );
        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Groupchat,
            "без type='groupchat' сервер отвергнет станцию"
        );
        assert_eq!(
            msg.subjects
                .get(&xmpp_parsers::message::Lang::default())
                .map(String::as_str),
            Some("Вечер Rust")
        );
        assert!(msg.bodies.is_empty(), "`<body/>` в теме не нужен");
    }

    /// Комната, которая не парсится как JID, — не команда, а опечатка: станцию
    /// с кривым адресатом слать нельзя, иначе её проглотит сервер.
    #[test]
    fn test_room_topic_message_rejects_a_bad_room() {
        assert!(room_topic_message("not a jid", "t").is_none());
    }

    #[test]
    fn test_extract_room_topic_reads_the_subject() {
        let xml = "<message xmlns='jabber:client' type='groupchat' from='room@conf.test/alice'>\
                   <subject>Вечер Rust</subject></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert_eq!(extract_room_topic(&msg).as_deref(), Some("Вечер Rust"));
    }

    /// Обычная реплика темой считаться не обязана — иначе каждое сообщение
    /// комнаты печаталось бы как смена темы.
    #[test]
    fn test_extract_room_topic_ignores_plain_messages() {
        let xml = "<message xmlns='jabber:client' type='groupchat' from='room@conf.test/alice'>\
                   <body>hi</body></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert!(extract_room_topic(&msg).is_none());
    }

    /// `xml:lang` у `<subject/>` — не повод терять тему.
    #[test]
    fn test_extract_room_topic_falls_back_to_any_language() {
        let xml = "<message xmlns='jabber:client' type='groupchat' from='room@conf.test'>\
                   <subject xml:lang='en'>Topic</subject></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert_eq!(extract_room_topic(&msg).as_deref(), Some("Topic"));
    }

    /// Тема в `groupchat`-станции — событие комнаты. Личным сообщением её делал
    /// отсутствовавший здесь признак `type`, и на `/join` вырастал второй буфер:
    /// «чат» вида `room@conf/ник`, куда сваливалась тема комнаты.
    #[test]
    fn test_room_topic_of_routes_a_groupchat_subject_to_the_room() {
        let xml = "<message xmlns='jabber:client' type='groupchat' from='room@conf.test/alice'>\
                   <subject>Вечер Rust</subject></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert_eq!(
            room_topic_of(&msg, msg.from.as_ref().unwrap()),
            Some((
                "room@conf.test".to_string(),
                "alice".to_string(),
                "Вечер Rust".to_string()
            ))
        );
    }

    /// Тему объявляет и сама комната — без ресурса. Адресом всё равно остаётся
    /// комната, а не выдуманный участник.
    #[test]
    fn test_room_topic_of_of_a_bare_room_announcement() {
        let xml = "<message xmlns='jabber:client' type='groupchat' from='room@conf.test'>\
                   <subject>Тема</subject></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert_eq!(
            room_topic_of(&msg, msg.from.as_ref().unwrap()),
            Some((
                "room@conf.test".to_string(),
                "?".to_string(),
                "Тема".to_string()
            ))
        );
    }

    /// Та же тема в станции `type='chat'` остаётся личным сообщением: правило
    /// «subject — событие комнаты» живёт ровно на `type='groupchat'`.
    #[test]
    fn test_room_topic_of_leaves_a_personal_subject_alone() {
        let xml = "<message xmlns='jabber:client' type='chat' from='alice@test'>\
                   <subject>Привет</subject></message>";
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert_eq!(
            room_topic_of(&msg, msg.from.as_ref().unwrap()),
            None,
            "личная тема не имеет права становиться событием комнаты"
        );
    }

    /// XEP-0184: подтверждение станции без `@id` не должно выдумывать идентификатор.
    #[test]
    fn test_receipt_element_without_an_id() {
        let el = receipt_element(None);
        assert_eq!(el.name(), "received");
        assert_eq!(el.ns(), "urn:xmpp:receipts");
        assert_eq!(el.attr("id"), None, "просили без id — вставлять нечего");
    }

    /// Обычный id возвращается дословно.
    #[test]
    fn test_receipt_element_keeps_a_plain_id() {
        assert_eq!(receipt_element(Some("abc123")).attr("id"), Some("abc123"));
    }

    /// `&` в `@id` — не атака, а штатные данные: на проводе это `&amp;`, и
    /// парсер станций отдаёт нам уже разэкранированную `&`. Подстановка в
    /// шаблон без экранирования даёт битый XML, а `.expect()` на нём — panic
    /// XMPP-задачи: вместе с подтверждением умирал весь сеанс, включая таймеры
    /// Stream Management и пинга.
    #[test]
    fn test_receipt_element_survives_an_ampersand_id() {
        let el = receipt_element(Some("a&b"));
        let mut buf = Vec::new();
        el.write_to(&mut buf).expect("сериализация подтверждения");
        let xml = String::from_utf8(buf).expect("XML пишется в UTF-8");
        let round: minidom::Element = xml.parse().expect("разбирается обратно");
        assert_eq!(round.attr("id"), Some("a&b"), "id обязан дойти целым: {xml}");
    }

    /// `@id` входящей станции — данные собеседника, а не наши. Прежний код
    /// подставлял их в XML-строку и парсил результат с `.expect()`: кавычка в
    /// id роняла XMPP-задачу вместе со всеми таймерами SM и пинга, а удачно
    /// подобранное значение дописало бы чужие элементы в исходящую станцию —
    /// ту, что уходит от нашего имени.
    #[test]
    fn test_receipt_element_survives_a_hostile_id() {
        let hostile = r#"x"/><evil xmlns="urn:xmpp:evil"/>"#;
        let el = receipt_element(Some(hostile));
        assert_eq!(el.name(), "received", "подтверждение остаётся подтверждением");
        assert_eq!(el.children().count(), 0, "чужих элементов в станции нет");
        let mut buf = Vec::new();
        el.write_to(&mut buf).expect("сериализация подтверждения");
        let xml = String::from_utf8(buf).expect("XML пишется в UTF-8");
        let round: minidom::Element = xml
            .parse()
            .expect("сериализованное подтверждение обязано разбираться");
        assert_eq!(
            round.attr("id"),
            Some(hostile),
            "значение обязано остаться данными, а не разметкой: {xml}"
        );
    }

    /// `<result id>` (XEP-0313 §4.2 — UID записи) и `<stanza-id>` обёртки
    /// `<forwarded>` — оба ключа архива; `@id` и `<origin-id>` внутренней
    /// станции — её собственный id. Первые не дают повторной выкладке удвоить
    /// строку, вторые — живой доставке встретиться со своей архивной копией.
    #[test]
    fn test_extract_mam_forwarded_collects_ids() {
        let xml = r#"<message xmlns='jabber:client' from='server@example.org' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='q1'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>
      <stanza-id xmlns='urn:xmpp:sid:0' id='archive-9' by='archiver@example.org'/>
      <message xmlns='jabber:client' from='me@example.org/laptop' to='alice@example.org'
               type='chat' id='xtui-7'>
        <origin-id xmlns='urn:xmpp:sid:0' id='xtui-7'/>
        <body>привет</body>
      </message>
    </forwarded>
  </result>
</message>"#;
        let msg = message_from_xml(xml);
        let Archived { from, to, body, ids, stamp, .. } =
            extract_mam_forwarded(&msg).expect("should extract ids");
        assert_eq!(from.to_string(), "me@example.org/laptop");
        assert_eq!(to.map(|j| j.to_string()).as_deref(), Some("alice@example.org"));
        assert_eq!(body, "привет");
        assert_eq!(stamp, Some(1577836800));
        assert_eq!(
            ids,
            vec![
                ("q1".to_string(), IdKind::Result),
                ("archive-9".to_string(), IdKind::Result),
                ("xtui-7".to_string(), IdKind::Origin),
            ],
            "`@id` и `<origin-id>` — одно значение, сворачивается в один ключ; \
             UID из `<result id/>` идёт первым, он обязательный"
        );
    }

    /// Станза архива без `from` — битая строка: пропускаем её, но не всю
    /// выкладку (`?` прежде выходил из всей функции).
    #[test]
    fn test_extract_mam_forwarded_without_from_is_skipped() {
        let xml = r#"<message xmlns='jabber:client' from='server@example.org' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='q2'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' type='chat'><body>без автора</body></message>
    </forwarded>
  </result>
</message>"#;
        assert!(extract_mam_forwarded(&message_from_xml(xml)).is_none());
    }

    // -----------------------------------------------------------------------
    // parse_xep0082_stamp
    // -----------------------------------------------------------------------

    #[test]
    fn test_parse_xep0082_stamp_basic() {
        assert_eq!(parse_xep0082_stamp("2020-01-01T00:00:00Z"), Some(1577836800));
    }

    #[test]
    fn test_parse_xep0082_stamp_with_millis() {
        // С милисекундами: 2020-01-01T00:00:00.123Z
        assert_eq!(parse_xep0082_stamp("2020-01-01T00:00:00.123Z"), Some(1577836800));
    }

    #[test]
    fn test_parse_xep0082_stamp_invalid() {
        assert_eq!(parse_xep0082_stamp("not-a-date"), None);
        assert_eq!(parse_xep0082_stamp("2020-13-01T00:00:00Z"), None);
        assert_eq!(parse_xep0082_stamp(""), None);
    }

    // -----------------------------------------------------------------------
    // Carbons extraction tests
    // -----------------------------------------------------------------------

    /// Построить carbons-сообщение для тестов.
    fn make_carbons_message(
        direction: &str, // "received" или "sent"
        inner_from: &str,
        inner_body: &str,
    ) -> Message {
        make_carbons_message_full(direction, &format!("from='{inner_from}'"), inner_body, "")
    }

    /// То же, но с произвольными атрибутами и детьми внутреннего `<message/>`:
    /// `id`, `to`, `<delay/>` и `<stanza-id/>` значат для нас ровно столько же,
    /// сколько сам текст.
    fn make_carbons_message_full(
        direction: &str,
        inner_attrs: &str,
        inner_body: &str,
        inner_extra: &str,
    ) -> Message {
        // Все реальные серверы включают `to` в inner-сообщение carbon.
        // Если вызывающий не указал `to` явно, добавляем заглушку.
        let attrs = if inner_attrs.contains("to=") {
            inner_attrs.to_string()
        } else {
            format!("{inner_attrs} to='bob@example.org'")
        };
        let xml = format!(
            r#"<message xmlns='jabber:client' from='user@example.org/res' type='chat'>
  <{direction} xmlns='urn:xmpp:carbons:2'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' {attrs} type='chat'>
        <body>{inner_body}</body>
        {inner_extra}
      </message>
    </forwarded>
  </{direction}>
</message>"#
        );
        message_from_xml(&xml)
    }

    #[test]
    fn test_extract_carbons_received() {
        let msg = make_carbons_message(
            "received",
            "alice@example.org/phone",
            "Hello from phone!",
        );
        let carbon = extract_carbons(&msg).expect("should extract carbons");
        assert!(!carbon.sent, "`<received/>` — чужое сообщение");
        assert_eq!(carbon.from.to_string(), "alice@example.org/phone");
        let body = carbon.inner.bodies.get(
            &xmpp_parsers::message::Lang::default()
        ).map(|s| s.as_str()).unwrap_or("");
        assert_eq!(body, "Hello from phone!");
    }

    #[test]
    fn test_extract_carbons_sent() {
        let msg = make_carbons_message(
            "sent",
            "bob@example.org/laptop",
            "Sent from laptop",
        );
        let carbon = extract_carbons(&msg).expect("should extract carbons");
        assert!(carbon.sent, "`<sent/>` — моё сообщение с другого ресурса");
        assert_eq!(carbon.from.to_string(), "bob@example.org/laptop");
        let body = carbon.inner.bodies.get(
            &xmpp_parsers::message::Lang::default()
        ).map(|s| s.as_str()).unwrap_or("");
        assert_eq!(body, "Sent from laptop");
    }

    /// `<sent/>` без `from` (так делают некоторые серверы): собеседник —
    /// получатель. Иначе моя же реплика уезжала бы в буфер «сам с собой».
    #[test]
    fn test_extract_carbons_sent_without_from_uses_to() {
        let msg = make_carbons_message_full(
            "sent",
            "to='alice@example.org'",
            "written on laptop",
            "",
        );
        let carbon = extract_carbons(&msg).expect("should extract carbons");
        assert!(carbon.sent);
        assert_eq!(carbon.from.to_string(), "alice@example.org");
    }

    /// Carbon-копия вчерашнего сообщения обязана нести вчерашнюю дату: `<delay>`
    /// лежит внутри пересланной станции, а раньше его не читали вовсе.
    #[test]
    fn test_extract_carbons_carries_delay_and_ids() {
        let msg = make_carbons_message_full(
            "received",
            "from='alice@example.org' id='m-42'",
            "yesterday",
            r#"<delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>
               <stanza-id xmlns='urn:xmpp:sid:0' id='S-7' by='example.org'/>"#,
        );
        let carbon = extract_carbons(&msg).expect("carbons with delay");
        assert_eq!(carbon.stamp, Some(1577836800), "дата берётся из <delay> станции");
        assert!(
            carbon.ids.contains(&("m-42".to_string(), IdKind::Origin)),
            "{:?}",
            carbon.ids
        );
        assert!(
            carbon.ids.contains(&("S-7".to_string(), IdKind::Stanza)),
            "{:?}",
            carbon.ids
        );
    }

    #[test]
    fn test_extract_carbons_regular_message() {
        // Обычное сообщение без carbons — должно вернуть None
        let from = xmpp_parsers::jid::Jid::from_str("friend@example.org").unwrap();
        let mut plain_msg = Message::new(Some(from));
        plain_msg.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "hello".into(),
        );
        assert!(extract_carbons(&plain_msg).is_none(),
            "regular message should not be detected as carbons");
    }

    // -----------------------------------------------------------------------
    // XmppClient::spawn — каналы
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_spawn_creates_channels() {
        let account = AccountConfig {
            jid: "test@localhost".into(),
            password_command: vec!["echo".into(), "pwd".into()],
            resource: None,
            nick: None,
            network: NetworkConfig::default(),
            mam: MamConfig::default(),
            openpgp: crate::config::OxConfig::default(),
            bookmarks: crate::config::BookmarksConfig::default(),
            upload: crate::config::UploadConfig::default(),
        };

        let (_hist, _dir) = mock_history();
        let (client, mut _rx) = XmppClient::spawn(account, "test-password".into(), _hist, None, None, None, None);

        // Проверяем, что канал команд жив
        assert!(client.cmd_tx.send(XmppCommand::Disconnect).is_ok());
        assert!(client.cmd_tx.send(XmppCommand::Disconnect).is_ok());

        // Отключаемся и ждём, что канал событий закроется (run завершится)
        // Но не больше 5 секунд — если не закрылся, просто пропускаем
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            async {
                // Ждём закрытия rx (run завершился после Disconnect)
                // или любого события
                let _ = _rx.recv().await;
            },
        ).await.ok();
    }

    #[tokio::test]
    async fn test_spawn_invalid_jid() {
        let account = AccountConfig {
            jid: "not a valid jid at all".into(),
            password_command: vec!["echo".into(), "pwd".into()],
            resource: None,
            nick: None,
            network: NetworkConfig::default(),
            mam: MamConfig::default(),
            openpgp: crate::config::OxConfig::default(),
            bookmarks: crate::config::BookmarksConfig::default(),
            upload: crate::config::UploadConfig::default(),
        };

        let (_hist, _dir) = mock_history();
        let (_client, mut rx) = XmppClient::spawn(account, "test-password".into(), _hist, None, None, None, None);

        // Должен прийти Error, т.к. JID не парсится
        let event = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            rx.recv(),
        ).await;

        match event {
            Ok(Some(XmppEvent::Error(ref msg))) => {
                assert!(msg.contains("jid") || msg.contains("parse")
                    || msg.contains("invalid") || msg.contains("domain")
                    || msg.contains("idna"),
                    "error should mention parsing/domain/idna: {msg}");
            }
            Ok(Some(other)) => panic!("expected Error, got {other:?}"),
            Ok(None) => panic!("channel closed"),
            Err(_) => panic!("timeout"),
        }
    }

    // -----------------------------------------------------------------------
    // Надзор за XMPP-потоком (F9)
    // -----------------------------------------------------------------------

    /// Фейковая «попытка прожить сессию»: паникует на первом запуске, на
    /// втором — завершается сама. Счётчик в `Arc<AtomicU32>`: попытку держит
    /// `tokio::spawn`, потому будущее обязано быть `Send` — `Rc`/`Cell` отпадают.
    fn panics_once(
        counter: std::sync::Arc<std::sync::atomic::AtomicU32>,
    ) -> impl FnMut(
        &mut (),
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>,
    > {
        move |_| {
            let counter = counter.clone();
            Box::pin(async move {
                let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if n == 1 {
                    panic!("разбор станции упал");
                }
                Ok::<(), String>(())
            })
        }
    }

    #[tokio::test]
    async fn test_паника_не_убивает_поток_а_поднимает_его() {
        let started = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        supervise((), panics_once(started.clone()), |_| {}).await;
        assert_eq!(started.load(std::sync::atomic::Ordering::Relaxed), 2,
            "после паники поток обязан быть поднят заново, а не оставить клиента \
             молчащим навек");
    }

    #[tokio::test]
    async fn test_надзор_не_молчит_о_панике() {
        let lines: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let sink = lines.clone();
        supervise(
            (),
            panics_once(std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0))),
            move |m| sink.lock().unwrap().push(m),
        )
        .await;
        let held = lines.lock().unwrap().join("\n");
        assert!(held.contains("разбор станции упал"),
            "перезапуск без строки в журнале выглядит как нормальная работа: {held:?}");
    }

    #[tokio::test]
    async fn test_пять_паник_подряд_останавливают_надзор() {
        // Пауза растёт как 1,2,4,8 с: в tokio не включён `test-util`, потому
        // `start_paused` недоступен и тест идёт реальное время.
        let verdict = supervise(
            (),
            |_ctx: &mut ()| -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>,
            > { Box::pin(async move { panic!("падает всегда") }) },
            |_| {},
        )
        .await;
        assert_eq!(verdict, Supervision::GaveUp { attempts: PANIC_BUDGET },
            "бюджет подряд идущих паник — {PANIC_BUDGET}, дальше крутить диск бессмысленно");
    }

    #[tokio::test]
    async fn test_штатное_завершение_не_перезапускает_поток() {
        let started = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let n = started.clone();
        let verdict = supervise(
            (),
            move |_ctx: &mut ()| {
                let n = n.clone();
                Box::pin(async move {
                    n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Ok::<(), String>(())
                })
            },
            |_| {},
        )
        .await;
        assert_eq!(verdict, Supervision::Done,
            "/disconnect — не повод поднимать поток из мёртвых");
        assert_eq!(started.load(std::sync::atomic::Ordering::Relaxed), 1,
            "штатно отработавший поток запускается ровно один раз");
    }

    #[test]
    fn test_минута_живого_потока_обнуляет_счётчик_паник() {
        let step = panic_step(4, std::time::Duration::from_secs(61));
        assert_eq!(step, AfterPanic::Retry { streak: 1, wait: std::time::Duration::from_secs(1) },
            "паника после долгой живой работы — первая подряд, а не пятая");
    }

    #[test]
    fn test_пауза_перед_подъёмом_растёт_с_номером_паники() {
        let waits = (0..PANIC_BUDGET - 1)
            .map(|s| match panic_step(s, std::time::Duration::from_secs(1)) {
                AfterPanic::Retry { wait, .. } => wait.as_secs(),
                AfterPanic::GiveUp { .. } => {
                    panic!("стек {s} не должен исчерпывать бюджет")
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(waits, vec![1, 2, 4, 8],
            "сервер, на котором всё падает, не следует долбить с одной и той же частотой");
    }

    // -----------------------------------------------------------------------
    // History integration tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_store_incoming() {
        let dir = TempDir::with_prefix("xmpp-tui-store-incoming-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_message(&history, "me@test", "them@test", "hello!", Direction::Incoming, None, &[], &Author::UNKNOWN);

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "hello!");
        assert_eq!(msgs[0].direction, Direction::Incoming);
        assert_eq!(msgs[0].jid_local, "me@test");
        assert_eq!(msgs[0].jid_remote, "them@test");
    }

    #[test]
    fn test_store_outgoing() {
        let dir = TempDir::with_prefix("xmpp-tui-store-outgoing-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_message(&history, "me@test", "them@test", "hey there", Direction::Outgoing, None, &[], &Author::UNKNOWN);

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "hey there");
        assert_eq!(msgs[0].direction, Direction::Outgoing);
    }

    #[test]
    fn test_store_empty_body_skipped() {
        let dir = TempDir::with_prefix("xmpp-tui-store-empty-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_message(&history, "me@test", "them@test", "", Direction::Incoming, None, &[], &Author::UNKNOWN);
        store_message(&history, "me@test", "them@test", "", Direction::Outgoing, None, &[], &Author::UNKNOWN);

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert!(msgs.is_empty(), "empty bodies should not be stored");
    }

    #[test]
    fn test_store_multiple_messages() {
        let dir = TempDir::with_prefix("xmpp-tui-store-multi-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_message(&history, "me@test", "them@test", "first", Direction::Incoming, None, &[], &Author::UNKNOWN);
        store_message(&history, "me@test", "them@test", "second", Direction::Outgoing, None, &[], &Author::UNKNOWN);
        store_message(&history, "me@test", "them@test", "third", Direction::Incoming, None, &[], &Author::UNKNOWN);

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 3);
        // Most recent first
        assert_eq!(msgs[0].body, "third");
        assert_eq!(msgs[0].direction, Direction::Incoming);
        assert_eq!(msgs[1].body, "second");
        assert_eq!(msgs[1].direction, Direction::Outgoing);
        assert_eq!(msgs[2].body, "first");
        assert_eq!(msgs[2].direction, Direction::Incoming);
    }

    // -----------------------------------------------------------------------
    // Mood (XEP-0107)
    // -----------------------------------------------------------------------

    #[test]
    fn test_mood_build_element_happy() {
        let mood = MoodVariant::Happy;
        let elem = build_mood_element(&mood, &None);
        assert_eq!(elem.name(), "mood");
        assert_eq!(elem.ns(), ns::MOOD);
        // Должен быть ровно один дочерний элемент: <happy/>
        let children: Vec<_> = elem.children().collect();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name(), "happy");
        assert_eq!(children[0].ns(), ns::MOOD);
    }

    #[test]
    fn test_mood_build_element_with_text() {
        let mood = MoodVariant::Happy;
        let elem = build_mood_element(&mood, &Some("Feeling great!".into()));
        let children: Vec<_> = elem.children().collect();
        assert_eq!(children.len(), 2, "should have mood variant + text");
        // Первый — <happy/>, второй — <text>
        assert_eq!(children[0].name(), "happy");
        assert_eq!(children[1].name(), "text");
        assert_eq!(children[1].text(), "Feeling great!");
    }

    #[test]
    fn test_mood_build_element_sad() {
        let mood = MoodVariant::Sad;
        let elem = build_mood_element(&mood, &None);
        let children: Vec<_> = elem.children().collect();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name(), "sad");
    }

    #[test]
    fn test_mood_extract_from_message() {
        let mood = MoodVariant::InLove;
        let mood_elem = build_mood_element(&mood, &Some("Very much".into()));

        let mut msg = Message::new(Some(Jid::from_str("test@example").unwrap()));
        msg.payloads.push(mood_elem);

        let result = extract_mood(&msg);
        assert!(result.is_some());
        let (extracted, text) = result.unwrap();
        assert_eq!(extracted, MoodVariant::InLove);
        assert_eq!(text, Some("Very much".into()));
    }

    #[test]
    fn test_mood_extract_no_mood() {
        let msg = Message::new(Some(Jid::from_str("test@example").unwrap()));
        assert!(extract_mood(&msg).is_none());
    }

    #[test]
    fn test_extract_pep_mood_reads_direct_items_child() {
        // Неперсистентный узел: payload лежит в `<items/>` без обёртки `<item/>`.
        let el: minidom::Element = format!(
            "<event xmlns='{ev}'><items node='{mood}'>\
             <mood xmlns='{mood}'><happy/>\
             <text xmlns='{mood}'>кофе привезли</text></mood>\
             </items></event>",
            ev = ns::PUBSUB_EVENT,
            mood = ns::MOOD,
        )
        .parse()
        .unwrap();
        let mut msg = Message::new(Some(Jid::from_str("friend@example.org").unwrap()));
        msg.payloads.push(el);
        let (variant, text) = extract_pep_mood(&msg).expect("PEP-mood должен разбираться");
        assert_eq!(variant, MoodVariant::Happy);
        assert_eq!(text.as_deref(), Some("кофе привезли"));
    }

    #[test]
    fn test_extract_pep_mood_ignores_foreign_nodes() {
        // Букмарки и прочие PEP-узлы к настроению отношения не имеют.
        let el: minidom::Element = format!(
            "<event xmlns='{ev}'><items node='urn:xmpp:bookmarks:1'>\
             <item id='room@conf.example.org'><conference xmlns='urn:xmpp:bookmarks:1'/></item>\
             </items></event>",
            ev = ns::PUBSUB_EVENT,
        )
        .parse()
        .unwrap();
        let mut msg = Message::new(None);
        msg.payloads.push(el);
        assert!(extract_pep_mood(&msg).is_none());
    }

    #[test]
    fn test_subscription_replies_confirm_and_mirror() {
        let mut pres = Presence::new(PresenceType::Subscribe);
        let from = Jid::from_str("alice@example.org/телефон").unwrap();
        pres.from = Some(from.clone());
        let replies = subscription_replies(&pres, &from, "me@example.org");
        assert_eq!(replies.len(), 2, "subscribed + встречный subscribe");
        assert_eq!(replies[0].type_, PresenceType::Subscribed);
        assert_eq!(
            replies[0].to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("alice@example.org/телефон"),
            "подтверждение — отправителю станции, с ресурсом"
        );
        assert_eq!(replies[1].type_, PresenceType::Subscribe);
        assert_eq!(
            replies[1].to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("alice@example.org"),
            "встречная подписка — на bare-адрес"
        );
    }

    #[test]
    fn test_subscription_replies_silent_on_availability_and_self() {
        // Обычное присутствие — не просьба подписки.
        let avail = Presence::new(PresenceType::None);
        let from = Jid::from_str("alice@example.org").unwrap();
        assert!(subscription_replies(&avail, &from, "me@example.org").is_empty());
        // `subscribe` нам же от нашего второго ресурса — решает сервер.
        let mut own = Presence::new(PresenceType::Subscribe);
        let own_from = Jid::from_str("me@example.org/ноутбук").unwrap();
        own.from = Some(own_from.clone());
        assert!(subscription_replies(&own, &own_from, "me@example.org").is_empty());
    }

    #[test]
    fn test_implicit_subscribe_asks_once_per_bare() {
        let mut msg = Message::new(Some(Jid::from_str("me@example.org").unwrap()));
        msg.type_ = xmpp_parsers::message::MessageType::Chat;
        let from = Jid::from_str("alice@example.org/телефон").unwrap();
        let mut wanted: HashSet<String> = HashSet::new();
        let first = implicit_subscribe(&msg, &from, "me@example.org", &mut wanted)
            .expect("персональный чат запрашивает подписку");
        assert_eq!(first.type_, PresenceType::Subscribe);
        assert_eq!(
            first.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("alice@example.org")
        );
        assert!(
            implicit_subscribe(&msg, &from, "me@example.org", &mut wanted).is_none(),
            "сообщение от уже подписанного контакта — молчание"
        );
    }

    #[test]
    fn test_implicit_subscribe_skips_rooms_and_self() {
        let mut wanted: HashSet<String> = HashSet::new();
        // Комната — не собеседник.
        let mut gc = Message::new(None);
        gc.type_ = xmpp_parsers::message::MessageType::Groupchat;
        let room = Jid::from_str("room@conference.example.org/nick").unwrap();
        assert!(implicit_subscribe(&gc, &room, "me@example.org", &mut wanted).is_none());
        // Личный чат от собственного второго ресурса.
        let mut own = Message::new(None);
        own.type_ = xmpp_parsers::message::MessageType::Chat;
        let own_jid = Jid::from_str("me@example.org/ноутбук").unwrap();
        assert!(implicit_subscribe(&own, &own_jid, "me@example.org", &mut wanted).is_none());
        assert!(wanted.is_empty(), "отметок о подписке остаться не должно");
    }

    #[test]
    fn test_mood_event_debug() {
        let ev = XmppEvent::MoodReceived {
            from: Jid::from_str("friend@example.org").unwrap(),
            mood: "Happy".into(),
            text: Some("Feeling good".into()),
        };
        let debug = format!("{ev:?}");
        assert!(debug.contains("MoodReceived"));
        assert!(debug.contains("friend@example.org"));
        assert!(debug.contains("Happy"));
    }

    #[test]
    fn test_mood_setmood_debug() {
        let cmd = XmppCommand::SetMood {
            mood: Some("happy".into()),
            text: Some("text".into()),
        };
        let debug = format!("{cmd:?}");
        assert!(debug.contains("SetMood"));
        assert!(debug.contains("happy"));
    }

    // -----------------------------------------------------------------------
    // Транспорт: network.server / network.port / network.tls / account.resource
    // -----------------------------------------------------------------------

    #[test]
    fn test_dns_config_without_overrides_is_srv_default() {
        let d = dns_config(&NetworkConfig::default(), "example.org");
        let dbg = format!("{d:?}");
        assert!(dbg.contains("UseSrv"), "{dbg}");
        assert!(dbg.contains("_xmpp-client._tcp"), "{dbg}");
        assert!(dbg.contains("5222"), "{dbg}");
        assert_eq!(d.to_string(), "example.org");
    }

    #[test]
    fn test_dns_config_port_only_changes_srv_fallback() {
        let net = NetworkConfig { server: None, port: Some(6222), tls: TlsPolicy::Required, tls_pins: Vec::new(), tls_tofu: false };
        let dbg = format!("{:?}", dns_config(&net, "example.org"));
        assert!(dbg.contains("UseSrv"), "{dbg}");
        assert!(dbg.contains("6222"), "{dbg}");
    }

    #[test]
    fn test_dns_config_explicit_host_skips_srv() {
        let net = NetworkConfig {
            server: Some("im.example.org".into()),
            port: Some(5280),
            tls: TlsPolicy::Required,
            tls_pins: Vec::new(),
            tls_tofu: false,
        };
        let d = dns_config(&net, "example.org");
        let dbg = format!("{d:?}");
        assert!(dbg.contains("NoSrv"), "{dbg}");
        assert_eq!(d.to_string(), "im.example.org:5280");
    }

    #[test]
    fn test_dns_config_host_without_port_uses_default_port() {
        let net = NetworkConfig {
            server: Some("im.example.org".into()),
            port: None,
            tls: TlsPolicy::Required,
            tls_pins: Vec::new(),
            tls_tofu: false,
        };
        assert_eq!(dns_config(&net, "example.org").to_string(), "im.example.org:5222");
    }

    #[test]
    fn test_connection_jid_without_resource_is_bare() {
        let bare = BareJid::from_str("user@example.org").unwrap();
        let jid = connection_jid(&bare, None).unwrap();
        assert_eq!(jid.to_string(), "user@example.org");
        assert!(jid.resource().is_none());
    }

    #[test]
    fn test_connection_jid_carries_configured_resource() {
        let bare = BareJid::from_str("user@example.org").unwrap();
        let jid = connection_jid(&bare, Some("laptop")).unwrap();
        assert_eq!(jid.to_string(), "user@example.org/laptop");
    }

    #[test]
    fn test_connection_jid_rejects_bad_resource() {
        let bare = BareJid::from_str("user@example.org").unwrap();
        // Ресурс проверяет resourceprep (пустой — Error::ResourceEmpty). Тишина
        // здесь означала бы «ресурс выбрал сервер», хотя просили конкретный.
        let err = connection_jid(&bare, Some("")).expect_err("пустой ресурс — не ресурс");
        assert!(err.contains("account.resource"), "{err}");
    }

    // (stores_in_history — тест в xep_0313::tests)

    // -----------------------------------------------------------------------
    // Ключ разговора и «это я?»
    // -----------------------------------------------------------------------

    #[test]
    fn test_bare_key_strips_resource() {
        assert_eq!(bare_key("alice@example.org/phone"), "alice@example.org");
        assert_eq!(bare_key("alice@example.org"), "alice@example.org");
        // Комната сама по себе — голый JID, `room@conf/nick` — уже участник.
        assert_eq!(bare_key("room@conference.test/nick"), "room@conference.test");
        // Непарсящееся значение остаётся как есть: ключ не должен терять данные.
        assert_eq!(bare_key("not a jid"), "not a jid");
    }

    #[test]
    fn test_is_own_compares_bare_jids() {
        let me = Jid::from_str("me@example.org/laptop").unwrap();
        assert!(is_own(&me, "me@example.org"));
        assert!(
            is_own(&me, "me@example.org/phone"),
            "ресурс у копии всегда свой, не тот что в конфиге"
        );
        assert!(!is_own(&me, "alice@example.org"));
    }

    #[test]
    fn test_extract_delay_reads_xep0203() {
        let delayed = message_from_xml(
            r#"<message xmlns='jabber:client' from='a@b' type='chat'>
                 <body>hi</body>
                 <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>
               </message>"#,
        );
        assert_eq!(extract_delay(&delayed), Some(1577836800));
        let live = message_from_xml(
            r#"<message xmlns='jabber:client' from='a@b' type='chat'><body>hi</body></message>"#,
        );
        assert_eq!(extract_delay(&live), None, "живое сообщение не имеет даты");
    }

    #[test]
    fn test_message_ids_collects_origin_and_stanza() {
        let msg = message_from_xml(
            r#"<message xmlns='jabber:client' from='alice@example.org' id='m-1' type='chat'>
                 <body>hi</body>
                 <origin-id xmlns='urn:xmpp:sid:0' id='m-1'/>
                 <stanza-id xmlns='urn:xmpp:sid:0' id='S-1' by='example.org'/>
               </message>"#,
        );
        assert_eq!(
            message_ids(&msg),
            vec![
                ("m-1".to_string(), IdKind::Origin),
                ("S-1".to_string(), IdKind::Stanza),
            ],
            "`@id` и `<origin-id>` — одно значение, один ключ"
        );
    }

    #[test]
    fn test_message_ids_empty_without_identifiers() {
        let msg = message_from_xml(
            r#"<message xmlns='jabber:client' from='alice@example.org' type='chat'><body>hi</body></message>"#,
        );
        assert!(message_ids(&msg).is_empty(), "пустой список дедуплицировать нечем");
    }

    // -----------------------------------------------------------------------
    // (mam_start, mam_fin_status, stores_in_history — тесты в xep_0313::tests)
    // -----------------------------------------------------------------------
    // Кэш результатов поиска
    // -----------------------------------------------------------------------

    /// Инвариант LRU: вытесняется старейший, перезапись своего ключа чужую
    /// запись не съедает. До этого у кэша не было ни одного теста — правка
    /// `insert` (clippy `map_entry`) без этого была бы вслепую.
    #[test]
    fn test_кэш_поиска_вытесняет_старейшего_а_не_свежего() {
        let mut cache = SearchCache::new(2);
        cache.insert("a".into(), vec![]);
        cache.insert("b".into(), vec![]);
        assert!(cache.get("a").is_some() && cache.get("b").is_some(), "обоих вместили");
        cache.insert("c".into(), vec![]);
        assert!(cache.get("a").is_none(), "старейший вытеснен");
        assert!(cache.get("b").is_some() && cache.get("c").is_some());
        cache.insert("c".into(), vec![]);
        assert!(
            cache.get("b").is_some() && cache.get("c").is_some(),
            "перезапись своего ключа — не новый ключ и не повод вытеснять"
        );
    }

    // -----------------------------------------------------------------------
    // Дедупликация истории
    // -----------------------------------------------------------------------

    /// Одна станза двумя дорогами (живьём, затем из архива) — одна строка в БД.
    #[test]
    fn test_store_message_dedups_by_id() {
        let dir = TempDir::with_prefix("xmpp-tui-store-dedup-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));
        let ids = [("xtui-1".to_string(), IdKind::Origin)];

        assert_eq!(
            store_message(
                &history, "me@test", "them@test", "привет", Direction::Outgoing, None, &ids, &Author::UNKNOWN
            ),
            StoreOutcome::New
        );
        assert_eq!(
            store_message(
                &history, "me@test", "them@test", "привет", Direction::Outgoing, Some(42), &ids, &Author::UNKNOWN
            ),
            StoreOutcome::Duplicate,
            "архивная копия той же станции не должна удваивать строку"
        );

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 1);
        // Осталась первая запись — с живой датой, а не архивной.
        assert!(msgs[0].timestamp > 42, "{:?}", msgs[0]);
    }

    /// В базу ложится тот же текст, что человек видит на экране: строки отсюда
    /// возвращаются в ленту при загрузке истории, минуя чистку на приёме, —
    /// управляющий знак, переживший запись, приезжает в терминал вторым заходом.
    #[test]
    fn test_в_базу_кладётся_текст_без_управляющих_знаков() {
        let dir = TempDir::with_prefix("xmpp-tui-store-scrub-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));
        store_message(
            &history,
            "me@test",
            "them@test",
            "до\u{1b}]0;ПРОВАЛ\u{7}после",
            Direction::Incoming,
            None,
            &[],
            &Author::UNKNOWN,
        );
        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        let bodies: Vec<&str> = msgs.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(
            bodies,
            ["до^[]0;ПРОВАЛ^Gпосле"],
            "станция из сети не должна оставлять в базе управляющих знаков"
        );
    }

    /// Тело станции, приехавшее из MAM-дампа, минует чистку на приёме и едет
    /// прямо в базу: без капа здесь гигантская станция осела бы на диске, а
    /// потом вернулась бы в ленту при загрузке истории (F7).
    #[test]
    fn test_гигантская_станция_кладётся_в_базу_капанной() {
        let dir = TempDir::with_prefix("xmpp-tui-store-cap-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));
        store_message(
            &history,
            "me@test",
            "them@test",
            &"A".repeat(crate::scrub::MAX_INBOUND_BODY * 2),
            Direction::Incoming,
            None,
            &[],
            &Author::UNKNOWN,
        );
        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 1, "кап не обязан менять число строк");
        assert!(
            msgs[0].body.len() <= crate::scrub::MAX_INBOUND_BODY,
            "в базу легло тело в {} байт",
            msgs[0].body.len()
        );
    }

    /// Ресурс отправителя не размножает переписку: `them@test/mobile` и
    /// `them@test/desktop` — один разговор.
    #[test]
    fn test_store_message_keys_conversation_by_bare_jid() {
        let dir = TempDir::with_prefix("xmpp-tui-store-bare-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        assert_eq!(
            store_message(
                &history, "me@test/desktop", "them@test/mobile", "раз",
                Direction::Incoming, None, &[], &Author::UNKNOWN
            ),
            StoreOutcome::New
        );
        assert_eq!(
            store_message(
                &history, "me@test/phone", "them@test/desktop", "два",
                Direction::Incoming, None, &[], &Author::UNKNOWN
            ),
            StoreOutcome::New
        );

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert_eq!(msgs.len(), 2, "оба сообщения в одном разговоре");
        assert!(
            msgs.iter()
                .all(|m| m.jid_remote == "them@test" && m.jid_local == "me@test"),
            "{:?}",
            msgs
        );
    }

    #[test]
    fn test_warn_about_tls_required_is_silent() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        warn_about_tls(&TlsPolicy::Required, &[], &tx);
        assert!(rx.try_recv().is_err(), "про required молчим");
        warn_about_tls(&TlsPolicy::Disabled, &[], &tx);
        match rx.try_recv().expect("disabled обязан предупреждать") {
            XmppEvent::Error(msg) => assert!(msg.contains("NOT encrypted"), "{msg}"),
            other => panic!("ожидался Error, получен {other:?}"),
        }
    }

    // ── F10: «пины заданы, а проверяется ли сертификат» ────────────────────

    #[test]
    fn test_plaintext_с_пинами_говорит_что_пины_не_работают() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        let pins = vec!["sha256:AAAA".to_owned()];
        warn_about_tls(&TlsPolicy::Disabled, &pins, &tx);
        let first = match rx.try_recv().expect("про plaintext обязаны предупреждать") {
            XmppEvent::Error(msg) => msg,
            other => panic!("ожидался Error, получен {other:?}"),
        };
        assert!(first.contains("NOT encrypted"), "{first}");
        let second = match rx.try_recv().expect("про мёртвые пины обязано второе сообщение") {
            XmppEvent::Error(msg) => msg,
            other => panic!("ожидался Error, получен {other:?}"),
        };
        assert!(second.contains("tls_pins"), "текст не про пины: {second}");
        assert!(rx.try_recv().is_err(), "третьего сообщения быть не должно");
    }

    #[test]
    fn test_plaintext_без_пинов_не_поминает_пины() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        warn_about_tls(&TlsPolicy::Disabled, &[], &tx);
        assert!(rx.try_recv().is_ok(), "про plaintext — первое");
        assert!(
            rx.try_recv().is_err(),
            "пинов человек не задавал — и речи о них быть не должно"
        );
    }

    #[test]
    fn test_required_с_пинами_молчит() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        let pins = vec!["sha256:AAAA".to_owned()];
        warn_about_tls(&TlsPolicy::Required, &pins, &tx);
        assert!(
            rx.try_recv().is_err(),
            "required + пины = штатный строгий режим, warning не за что"
        );
    }

    // ── F10: условие TOFU-опроса (инверсия `!is_empty() == false`) ──────────

    #[test]
    fn test_tofu_опрос_нужен_когда_своих_пинов_нет() {
        assert!(
            tofu_challenge_needed(&TlsPolicy::Required, true, &[]),
            "tls_tofu без своих пинов — человек обязан увидеть отпечаток ДО коннекта"
        );
    }

    #[test]
    fn test_tofu_опроса_нет_когда_человек_задал_пины() {
        let pins = vec!["sha256:AAAA".to_owned()];
        assert!(
            !tofu_challenge_needed(&TlsPolicy::Required, true, &pins),
            "со своими пинами работает Pinned-верификатор, спрашивать не о чем"
        );
    }

    #[test]
    fn test_tofu_опроса_нет_при_plaintext() {
        assert!(
            !tofu_challenge_needed(&TlsPolicy::Disabled, true, &[]),
            "при tls = \"disabled\" сертификата нет — опрашивать не о чём"
        );
    }

    #[test]
    fn test_tofu_опроса_нет_когда_tofu_выключен() {
        assert!(
            !tofu_challenge_needed(&TlsPolicy::Required, false, &[]),
            "без tls_tofu клиент не имеет права требовать подтверждения"
        );
    }

    #[test]
    fn test_warn_about_tls_opportunistic_reports_no_fallback() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        warn_about_tls(&TlsPolicy::Opportunistic, &[], &tx);
        match rx.try_recv().expect("opportunistic обязан предупреждать") {
            XmppEvent::Error(msg) => assert!(msg.contains("plaintext fallback"), "{msg}"),
            other => panic!("ожидался Error, получен {other:?}"),
        }
    }

    // ------------------------------------------------------------------
    // XEP-0373: уведомление PEP о ключе — единственная дорога чужого ключа
    // в кэш проверки подписей
    // ------------------------------------------------------------------

    /// Станция `<message/>` с уведомлением PEP о публичном ключе, как её шлёт
    /// сервер после того, как контакт вывесил ключ (XEP-0373 §3).
    fn pep_key_message(fpr: &str, armored: &str) -> Message {
        let xml = format!(
            "<event xmlns='{ev}'><items node='{node}:{fpr}'><item id='{fpr}'>\
             <openpgp xmlns='{ox}'><public-key>{armored}</public-key></openpgp>\
             </item></items></event>",
            ev = ns::PUBSUB_EVENT,
            node = ns::OX_PUBKEYS,
            ox = ns::OX,
        );
        let mut msg = Message::new(Some(Jid::from_str("alice@example.org").unwrap()));
        msg.payloads
            .push(xml.parse::<minidom::Element>().expect("станция PEP"));
        msg
    }

    /// `ox_key_cache` не писал в себя никто, поэтому `OxManager::verify` не
    /// звался ни разу, а «🔑 … signed» в статус-буфере был недостижим.
    #[test]
    fn test_pep_key_notification_fills_the_verification_cache() {
        let (fpr, armor) = crate::xep_0373::test_public_key();
        let mut ox_state = OxState {
            enabled: true,
            encrypt: crate::config::OxEncryptMode::Off,
            manager: None,
            key_cache: OxKeyCache::new(),
            keystore: None,
            key_pending: Default::default(),
            fetches: Default::default(),
            contact_modes: Default::default(),
        };
        let from = Jid::from_str("alice@example.org/tel").unwrap();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();

        assert!(
            cache_pep_key(&pep_key_message(&fpr, &armor), &from, &mut ox_state, &ev_tx),
            "уведомление о ключе обязано быть погашено: тела у него нет"
        );
        let stored = ox_state.key_cache
            .get(&from.to_bare())
            .expect("ключ обязан попасть в кэш проверки подписей");
        assert_eq!(stored.as_str(), armor.trim(), "в кэше лежит ключ, а не обещание ключа");
        assert_eq!(fingerprint_of_armored(stored).expect("отпечаток"), fpr);
    }

    /// Молоток не должен быть слишком широким: съев обычное сообщение, клиент
    /// потерял бы всю переписку, приняв её за уведомление о ключе.
    #[test]
    fn test_an_ordinary_message_is_not_a_key_notification() {
        let mut msg = Message::new(Some(Jid::from_str("alice@example.org").unwrap()));
        msg.payloads.push(
            "<body xmlns='jabber:client'>привет</body>"
                .parse::<minidom::Element>()
                .expect("станза тела"),
        );
        let mut ox_state = OxState {
            enabled: true,
            encrypt: crate::config::OxEncryptMode::Off,
            manager: None,
            key_cache: OxKeyCache::new(),
            keystore: None,
            key_pending: Default::default(),
            fetches: Default::default(),
            contact_modes: Default::default(),
        };
        let from = Jid::from_str("alice@example.org").unwrap();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();

        assert!(
            !cache_pep_key(&msg, &from, &mut ox_state, &ev_tx),
            "обычное сообщение обязано дойти до ветки сообщений"
        );
        assert!(ox_state.key_cache.is_empty());
    }

    /// Без включённого OpenPGP проверять подписи нечем, но и рисовать в чате
    /// нечего: станция всё равно гасится, только кэш остаётся пустым.
    #[test]
    fn test_a_key_notification_is_swallowed_even_without_openpgp() {
        let (fpr, armor) = crate::xep_0373::test_public_key();
        let mut ox_state = OxState {
            enabled: false,
            encrypt: crate::config::OxEncryptMode::Off,
            manager: None,
            key_cache: OxKeyCache::new(),
            keystore: None,
            key_pending: Default::default(),
            fetches: Default::default(),
            contact_modes: Default::default(),
        };
        let from = Jid::from_str("alice@example.org").unwrap();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();

        assert!(
            cache_pep_key(&pep_key_message(&fpr, &armor), &from, &mut ox_state, &ev_tx),
            "пустая строка «<alice@example.org> » — плохая замена ключу"
        );
        assert!(ox_state.key_cache.is_empty(), "без менеджера ключи в памяти не нужны");
    }

    /// Уведомление PEP о новом отпечатке — это подмена, а не обновление:
    /// старый ключ остаётся в кэше, контакт встаёт в лист ожидания, а TUI
    /// получает `OxKeyChanged`, а не спокойное `OxKeyCached`.
    #[test]
    fn pep_уведомление_о_сменившемся_ключе_не_съедает_старый() {
        let (fpr1, armor1) = crate::xep_0373::test_public_key();
        let (mut ox_state, _db) = ox_profile("pep-swap");
        let ks_dir = TempDir::with_prefix("xmpp-tui-ox-swap-ks-").unwrap();
        ox_state.keystore =
            Some(KeyStore::open(&ks_dir.path().join("openpgp")).expect("хранилище"));
        let from = Jid::from_str("alice@example.org").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();

        assert!(cache_pep_key(&pep_key_message(&fpr1, &armor1), &from, &mut ox_state, &tx));
        assert_eq!(
            ox_state.key_cache.get(&from.to_bare()).map(String::as_str),
            Some(armor1.trim()),
            "первый ключ — TOFU, привязываем"
        );

        let (mallory, _dm) = ox_profile("pep-swap-mallory");
        let m_armor = mallory.manager_ref().unwrap().public_key_armored().unwrap();
        let m_fpr = fingerprint_of_armored(&m_armor).unwrap();
        assert!(cache_pep_key(&pep_key_message(&m_fpr, &m_armor), &from, &mut ox_state, &tx));
        drop(tx);
        let mut events = Vec::new();
        while let Some(ev) = rx.blocking_recv() {
            events.push(ev);
        }
        assert!(
            events.iter().any(|e| matches!(e, XmppEvent::OxKeyChanged { .. })),
            "смена отпечатка обязана быть озвучена: {events:?}"
        );
        assert_eq!(
            ox_state.key_cache.get(&from.to_bare()).map(String::as_str),
            Some(armor1.trim()),
            "старый ключ обязан пережить подмену"
        );
        assert!(ox_state.key_pending.contains(&from.to_bare()));
    }

    // -------------------------------------------------------------------
    // OX: входящий шифротекст (XEP-0373)
    // -------------------------------------------------------------------

    /// OX-профиль поверх ключей в tempdir: `OxState` собран вручную, чтобы
    /// тест не генерировал ключи в `~/.config` живого пользователя.
    fn ox_profile(who: &str) -> (OxState, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-ox-{who}-")).unwrap();
        let mut mgr = OxManager::open_at(dir.path()).expect("каталог ключей");
        mgr.ensure_key().expect("ключ создан");
        (
            OxState {
                enabled: true,
                encrypt: crate::config::OxEncryptMode::Off,
                manager: Some(mgr),
                key_cache: OxKeyCache::new(),
                keystore: None,
                key_pending: Default::default(),
                fetches: Default::default(),
                contact_modes: Default::default(),
            },
            dir,
        )
    }

    /// Текст, пришедший шифротекстом, обязан отдать текст и **ровно** один
    /// вердикт подписи. Ложное `OxSignature { valid: false }` рядом с
    /// расшифрованным телом — это ⚠ на строке, где всё сошлось; ровно из-за
    /// таких ложных флагов верификации перестают читать.
    #[test]
    fn шифротекст_на_наш_ключ_отдаёт_текст_и_честь_подписанта() {
        let (mut bob, _db) = ox_profile("bob");
        let (alice, _da) = ox_profile("alice");
        let alice_armor = alice.manager.as_ref().unwrap().public_key_armored().unwrap();
        let blob = alice
            .manager
            .as_ref()
            .unwrap()
            .encrypt(
                &bob.manager.as_ref().unwrap().public_key_armored().unwrap(),
                "тайное тело",
            )
            .unwrap();
        bob.key_cache.insert(
            Jid::from_str("peer@example.org").unwrap().to_bare(),
            alice_armor,
        );

        let (tx, mut rx) = mpsc::unbounded_channel();
        let from = Jid::from_str("peer@example.org/телефон").unwrap();
        let opened = ox_open_incoming(Some(blob), &from, false, &bob, &tx);
        drop(tx);

        assert_eq!(opened.as_deref(), Some("тайное тело"), "шифротекст не отдал текст");
        let mut events: Vec<XmppEvent> = Vec::new();
        while let Some(ev) = rx.blocking_recv() {
            events.push(ev);
        }
        assert_eq!(events.len(), 1, "ленте нужен один вердикт, а не «текст + подозрение»");
        match &events[0] {
            XmppEvent::OxSignature { valid, fingerprint, .. } => {
                assert!(valid, "подпись совпала с ключом собеседника, но помечена ⚠");
                assert!(fingerprint.is_some(), "подписант назван отпечатком");
            }
            other => panic!("ожидался вердикт подписи, пришло {other:?}"),
        }
    }

    /// Чужой шифротекст (не на наши ключи) — не «сообщение потерялось» и не
    /// «подпись не совпала»: показать надо заглушку, а причину сказать один раз.
    #[test]
    fn шифротекст_не_на_наш_ключ_объясняется_и_не_врет_о_подписи() {
        let (bob, _db) = ox_profile("bob-foreign");
        let (alice, _da) = ox_profile("alice-foreign");
        let carol_armor = {
            let (carol, _dc) = ox_profile("carol-foreign");
            carol.manager.unwrap().public_key_armored().unwrap()
        };
        let blob = alice
            .manager
            .as_ref()
            .unwrap()
            .encrypt(&carol_armor, "не для Боба")
            .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let from = Jid::from_str("peer@example.org").unwrap();
        let opened = ox_open_incoming(Some(blob), &from, false, &bob, &tx);
        drop(tx);

        assert!(opened.is_none(), "не свой шифротекст не должен притворяться текстом");
        let mut events: Vec<XmppEvent> = Vec::new();
        while let Some(ev) = rx.blocking_recv() {
            events.push(ev);
        }
        assert!(
            matches!(events.first(), Some(XmppEvent::OxUndecryptable { reason, .. }) if !reason.is_empty()),
            "нечитаемое сообщение обязано быть объяснено: {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(e, XmppEvent::OxSignature { valid: false, .. })),
            "не расшифрованное сообщение не бывает «подписанным неверно»: {events:?}"
        );
    }

    /// Свою же станцию (`<sent/>`, эхо, наша строка архива) мы читаем своим
    /// ключом — signcrypt шифрует и отправителя. Без этого carbon своей
    /// зашифрованной реплики выглядел бы нечитаемым.
    #[test]
    fn свою_станцию_расшифровываем_собственным_ключом() {
        let (me, _dm) = ox_profile("self");
        let blob = me
            .manager
            .as_ref()
            .unwrap()
            .encrypt(
                &me.manager.as_ref().unwrap().public_key_armored().unwrap(),
                "эхо с телефона",
            )
            .unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let peer = Jid::from_str("peer@example.org").unwrap();
        let opened = ox_open_incoming(Some(blob), &peer, true, &me, &tx);

        assert_eq!(opened.as_deref(), Some("эхо с телефона"));
    }

    /// Архивная строка приходит без станса (`<result/><forwarded/>`), поэтому
    /// контейнер вынимается извлекателем архива: без него расшифровка опоздала
    /// бы и к показу, и в `history.db`.
    #[test]
    fn архивная_строка_несёт_и_свой_openpgp_контейнер() {
        let xml = r#"<message xmlns='jabber:client' to='me@example.org/laptop'>
  <result xmlns='urn:xmpp:mam:2' queryid='q1' id='archive-1'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' type='chat' from='peer@example.org/mobile'>
        <body>This message is OpenPGP-encrypted.</body>
        <openpgp xmlns='urn:xmpp:openpgp:0'><payload>YWJjZA==</payload></openpgp>
      </message>
    </forwarded>
  </result>
</message>"#;
        let msg = message_from_xml(xml);
        let Archived { body, ox, .. } = extract_mam_forwarded(&msg).expect("архивная строка");

        assert_eq!(body, "This message is OpenPGP-encrypted.");
        assert_eq!(
            ox.as_deref(),
            Some("abcd".as_bytes()),
            "в архиве base64 контейнера — клиент обязан и оттуда его вынуть"
        );
    }

    // -------------------------------------------------------------------
    // OX: body_message с подписью, полный цикл sign→verify
    // -------------------------------------------------------------------

    /// `body_message` с `ox_sig` должна вкладывать `<openpgp>` payload
    /// в станцию.
    #[test]
    fn test_body_message_with_ox_sig_embeds_the_payload() {
        let to = Jid::from_str("alice@example.org").expect("valid JID");
        let dummy_sig = b"this-is-a-dummy-signature-for-testing";
        let (msg, _) = body_message(&to, "signed body", &None, Some(dummy_sig.as_slice()), false, None);

        let extracted = extract_ox_payload(&msg);
        assert!(extracted.is_some(), "OX payload обязан быть в станции");
        assert_eq!(extracted.unwrap(), dummy_sig, "payload совпадает с подписью");
    }

    /// `body_message` с `ox_sig` в комнатной станции — подпись не зависит
    /// от типа сообщения.
    #[test]
    fn test_body_message_with_ox_sig_in_groupchat() {
        let room = Jid::from_str("room@conf.test").expect("valid JID");
        let dummy_sig = b"room-signature";
        let (msg, _) = body_message(&room, "room body", &None, Some(dummy_sig.as_slice()), true, None);

        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Groupchat,
            "тип groupchat не меняется от наличия подписи"
        );
        let extracted = extract_ox_payload(&msg);
        assert!(extracted.is_some(), "OX payload есть и в комнатной станции");
    }

    /// `body_message` без `ox_sig` — никакого `<openpgp>` payload нет.
    #[test]
    fn test_body_message_without_ox_sig_has_no_payload() {
        let to = Jid::from_str("bob@example.org").expect("valid JID");
        let (msg, _) = body_message(&to, "plain body", &None, None, false, None);
        assert!(extract_ox_payload(&msg).is_none(), "без ox_sig payload'а быть не должно");
    }

    /// Политика исходящего тела — чистая функция, и каждая её клетка
    /// проверена: тихий plaintext там, где человек просил `always`, после
    /// факта не поймаешь вообще, а `auto` в комнате не должен шифровать на
    /// `room@conf` — ключ-то у каждого участника свой.
    #[test]
    fn test_ox_encrypt_plan_decisions() {
        use crate::config::OxEncryptMode::*;
        // Off — только подпись, даже когда ключ под рукой: включить OX и
        // включить шифрование — два разных решения пользователя.
        assert_eq!(ox_encrypt_plan(Off, false, true, false), OxSendPlan::Sign);
        assert_eq!(ox_encrypt_plan(Off, false, false, false), OxSendPlan::Sign);
        // Комната не шифруется никогда, даже при `always` с ключом.
        assert_eq!(ox_encrypt_plan(Auto, true, true, false), OxSendPlan::Sign);
        assert_eq!(ox_encrypt_plan(Always, true, true, false), OxSendPlan::Sign);
        // auto: есть ключ — шифруем; нет — уходит открытым (с предупреждением).
        assert_eq!(ox_encrypt_plan(Auto, false, true, false), OxSendPlan::Encrypt);
        assert_eq!(ox_encrypt_plan(Auto, false, false, false), OxSendPlan::Plaintext);
        // always: есть ключ — шифруем; нет — не уходит вовсе.
        assert_eq!(ox_encrypt_plan(Always, false, true, false), OxSendPlan::Encrypt);
        assert_eq!(ox_encrypt_plan(Always, false, false, false), OxSendPlan::Refused);
        // TOFU-ожидание (ключ сменился, не подтверждён): auto/always — отказ,
        // открытый текст здесь был бы даунгрейдом; off — подпись, как раньше.
        assert_eq!(ox_encrypt_plan(Auto, false, true, true), OxSendPlan::Refused);
        assert_eq!(ox_encrypt_plan(Always, false, true, true), OxSendPlan::Refused);
        assert_eq!(ox_encrypt_plan(Off, false, true, true), OxSendPlan::Sign);
        assert_eq!(ox_encrypt_plan(Always, true, true, true), OxSendPlan::Sign);
    }

    /// Станция зашифрованного сообщения: `<body/>` — заглушка, `<openpgp/>` —
    /// signcrypt-блоб. Блоб берётся не-UTF-8: base64 ловит этим любые попытки
    /// протащить шифротекст через `String`, а до отправки это единственное
    /// место, где на него можно посмотреть.
    #[test]
    fn test_body_message_with_ciphercontainer_carries_stub_and_blob() {
        let to = Jid::from_str("alice@example.org").expect("valid JID");
        let blob: Vec<u8> = vec![0x90, 0x00, 0xC1, 0xFE, 0x7F, 0x00, 0xB3];
        let (msg, _) =
            body_message(&to, ENCRYPTED_STUB_BODY, &None, Some(blob.as_slice()), false, None);

        assert_eq!(
            msg.bodies.get(&Lang::default()).map(String::as_str),
            Some(ENCRYPTED_STUB_BODY),
            "<body/> обязан нести заглушку, а не текст"
        );
        assert_eq!(
            extract_ox_payload(&msg).as_deref(),
            Some(blob.as_slice()),
            "блоб обязан доехать побайтово"
        );
    }

    /// Полный цикл: сгенерировать ключ → подписать → встроить в XML →
    /// извлечь → верифицировать.
    #[test]
    fn test_ox_full_cycle_sign_build_extract_verify() {
        use crate::xep_0373::OxManager;
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-ox-cycle-").unwrap();
        let mut mgr = OxManager::open_at(dir.path()).expect("OX manager");
        mgr.ensure_key().expect("key generation");

        let data = b"Hello, XMPP OpenPGP!";
        let signature = mgr.sign(data).expect("sign");

        // Строим элемент как при отправке
        let ox_elem = crate::xep_0373::build_ox_element(&signature);

        // Создаём сообщение с этим элементом
        let to = Jid::from_str("friend@example.org").expect("valid JID");
        let mut msg = xmpp_parsers::message::Message::new(Some(to));
        msg.payloads.push(ox_elem);

        // Извлекаем как при получении
        let extracted = extract_ox_payload(&msg)
            .expect("OX payload обязан извлекаться");

        // Верифицируем
        let pub_armored = mgr.public_key_armored().expect("public key");
        let valid = OxManager::verify(&pub_armored, data, &extracted)
            .expect("verification");
        assert!(valid, "подпись обязана пройти верификацию");

        // Неверные данные — отклоняются
        let invalid = OxManager::verify(&pub_armored, b"wrong data", &extracted)
            .expect("verification should not panic");
        assert!(!invalid, "чужие данные обязаны не верифицироваться");
    }

    // -------------------------------------------------------------------
    // Тип исходящей телесной станции (XEP-0045 §7.4 / RFC 6121 §5.1)
    // -------------------------------------------------------------------

    /// Комната обязана видеть `type='groupchat'` (XEP-0045 §7.4). Станция
    /// `type='chat'`, приехавшая на голый JID комнаты, — личное сообщение самой
    /// комнате: до участников она не доезжает, а локальное эхо тем временем уже
    /// нарисовала её как комнатный трафик.
    #[test]
    fn test_a_body_stanza_for_a_room_is_a_groupchat_stanza() {
        let room = Jid::from_str("room@conf.test").expect("valid JID");
        let (msg, id) = body_message(&room, "Привет всем", &None, None, true, None);
        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Groupchat,
            "комнатное тело обязано уезжать `groupchat`"
        );
        assert_eq!(
            msg.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("room@conf.test"),
            "groupchat адресуется голому JID комнаты"
        );
        assert_eq!(
            msg.bodies.get(&Lang::default()).map(String::as_str),
            Some("Привет всем")
        );
        assert!(id.starts_with("xtui-"), "id станции нужен истории: {id}");
    }

    /// Личный чат остаётся `type='chat'` (RFC 6121 §5.1).
    #[test]
    fn test_a_body_stanza_for_a_contact_is_a_chat_stanza() {
        let to = Jid::from_str("alice@example.org").expect("valid JID");
        let (msg, _) = body_message(&to, "привет", &None, None, false, None);
        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Chat,
            "личное тело не обязано притворяться комнатным"
        );
    }

    /// `@id` исходящего сообщения — ключ дедупа истории (`message_ids`), и он
    /// обязан различать процессы. Счётчик один на процесс и стартует с нуля,
    /// поэтому два клиента на одном аккаунте выдавали одинаковые `xtui-N`:
    /// carbon-копия реплики, ушедшей со второго устройства, попадала на ключ,
    /// уже занятый первым, и гасла как дубликат — и из ленты, и из базы.
    #[test]
    fn test_the_message_id_namespaces_the_process() {
        let to = Jid::from_str("alice@example.org").expect("valid JID");
        let (_, first) = body_message(&to, "раз", &None, None, false, None);
        let (_, second) = body_message(&to, "два", &None, None, false, None);
        assert_ne!(first, second, "id двух станз не обязан повторяться");
        assert!(
            first.starts_with(&format!("xtui-{}-", std::process::id())),
            "id станции обязан нести pid, иначе второй клиент на том же аккаунте\n\
             займёт тот же ключ и чужая копия сообщения утонет как дубликат: {first}"
        );
    }

    // -----------------------------------------------------------------------
    // Собственная реплика в комнате (XEP-0045 §7.4)
    // -----------------------------------------------------------------------

    /// Комната возвращает мою же станцию с тем же `@id`, а локальное эхо уже
    /// нарисовано в момент отправки: второй показ удвоил бы строку.
    #[test]
    fn test_the_rooms_own_replica_is_not_shown_twice() {
        let (history, _dir) = mock_history();
        let to = Jid::from_str("room@conf.test").expect("valid JID");
        let (_, id) = body_message(&to, "привет, комната", &None, None, true, None);
        // Копия обработчика `SendMessage`: исходящее пишется всегда, `log_muc`
        // режет только чужие комнатные строки.
        store_message(
            &history,
            "me@test/desktop",
            "room@conf.test",
            "привет, комната",
            Direction::Outgoing,
            None,
            &[(id.clone(), IdKind::Origin)],
            &Author::UNKNOWN,
        );
        // Вот что возвращает сервис: `from` — комната с моим ником, `@id` мой.
        let reflected = message_from_xml(&format!(
            "<message xmlns='jabber:client' from='room@conf.test/me' \
             to='me@test/desktop' type='groupchat' id='{id}'>\
             <body>привет, комната</body></message>"
        ));
        assert!(
            !room_message_is_new(&history, &message_ids(&reflected)),
            "отражённая собственная станция показана бы была вторично: id {id}"
        );
    }

    /// Чужую реплику по тому же признаку гасить нельзя: её id в нашей базе не
    /// бывает, а станция без id ни с чем не сопоставима.
    #[test]
    fn test_a_foreign_room_message_is_still_shown() {
        let (history, _dir) = mock_history();
        let foreign = message_from_xml(
            "<message xmlns='jabber:client' from='room@conf.test/alice' \
             to='me@test/desktop' type='groupchat' id='gajim-3'>\
             <body>привет, комната</body></message>",
        );
        assert!(
            room_message_is_new(&history, &message_ids(&foreign)),
            "чужую станцию с неизвестным id обязано быть видно"
        );
        let nameless = message_from_xml(
            "<message xmlns='jabber:client' from='room@conf.test/bob' \
             type='groupchat'><body>без id</body></message>",
        );
        assert!(
            room_message_is_new(&history, &message_ids(&nameless)),
            "станцию без id сопоставить не с чем — показываем"
        );
    }

    /// Порядок «сначала вердикт, потом запись» — не косметика: сама запись
    /// регистрирует id станции, и проверка после неё объявила бы чужую реплику
    /// уже показанной.
    #[test]
    fn test_the_show_verdict_precedes_the_history_write() {
        let (history, _dir) = mock_history();
        let foreign = message_from_xml(
            "<message xmlns='jabber:client' from='room@conf.test/carol' \
             type='groupchat' id='pidgin-11'><body>в комнату</body></message>",
        );
        let ids = message_ids(&foreign);
        assert!(room_message_is_new(&history, &ids), "первый показ чужой реплики");
        store_message(
            &history,
            "me@test",
            "room@conf.test",
            "в комнату",
            Direction::Incoming,
            None,
            &ids,
            &Author::UNKNOWN,
        );
        assert!(
            !room_message_is_new(&history, &ids),
            "та же станция вторично — уже показанная, порядок вызовов обязан это учитывать"
        );
    }

    /// Выборка из истории обязана отвечать всегда, в том числе когда замок
    /// отравлен. `Search` был единственным из четырёх обращений к общему
    /// мьютексу истории, кто звал `unwrap()`, а отравление необратимо: одна
    /// паника при записи входящего сообщения делала каждое последующее
    /// `/search` паникой уже в задаче XMPP — то есть мёртвым клиентом.
    #[test]
    fn test_a_poisoned_history_lock_answers_instead_of_killing_the_client() {
        let dir = TempDir::with_prefix("xmpp-tui-search-poison-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        let doomed = Arc::clone(&history);
        let killer = std::thread::spawn(move || {
            let _store = doomed.lock().unwrap();
            panic!("запись сообщения упала с ножом");
        });
        assert!(killer.join().is_err(), "тред-убийца обязан упасть сам");
        assert!(history.lock().is_err(), "ожидание: замок отравлен");

        let items = search_items(&history, "привет");
        assert!(items.is_empty(), "пустой ответ, а не паника: {items:?}");
    }

    /// Живая история отвечает структурированными результатами;
    /// промах — пустой список.
    #[test]
    fn test_search_items_returns_hits_and_empty_miss() {
        let dir = TempDir::with_prefix("xmpp-tui-search-lines-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));
        let _ = store_message(
            &history,
            "me@test",
            "them@test",
            "привет",
            Direction::Outgoing,
            None,
            &[],
            &Author::UNKNOWN,
        );

        let hits = search_items(&history, "привет");
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].jid_remote, "them@test");
        assert_eq!(hits[0].direction, Direction::Outgoing);
        assert_eq!(hits[0].body, "привет");
        // body_hl должна содержать маркеры совпадения
        assert!(hits[0].body_hl.contains('\x01'), "highlight открыт: {:?}", hits[0].body_hl);
        assert!(hits[0].body_hl.contains('\x02'), "highlight закрыт: {:?}", hits[0].body_hl);

        let miss = search_items(&history, "отсутствует");
        assert!(miss.is_empty(), "промах — пустой список: {miss:?}");
    }

    /// XEP-0082 §3.2: пояс — либо «Z», либо числовое смещение, и оба
    /// законны. Пока разбирался только «Z», `<delay stamp='…+03:00'/>` от
    /// транспорта или шлюза считался станцией без даты.
    #[test]
    fn test_a_stamp_with_a_numeric_zone_offset_is_a_stamp_too() {
        assert_eq!(
            parse_xep0082_stamp("2020-01-01T15:00:00+03:00"),
            Some(1_577_880_000),
            "положительное смещение"
        );
        assert_eq!(
            parse_xep0082_stamp("2020-01-01T00:00:00-05:00"),
            Some(1_577_854_800),
            "отрицательное смещение"
        );
        assert_eq!(
            parse_xep0082_stamp("2020-01-01T00:00:00.500+03:00"),
            Some(1_577_826_000),
            "дробные секунды не мешают поясу"
        );
    }

    /// Пояс обязателен: наивное «2020-01-01T00:00:00» — не дата-время, а
    /// молчаливый сдвиг границы MAM на неизвестное число часов. Смещение за
    /// пределами суток — не дата тоже.
    #[test]
    fn test_a_stamp_without_a_usable_zone_is_refused() {
        assert_eq!(parse_xep0082_stamp("2020-01-01T00:00:00"), None);
        assert_eq!(parse_xep0082_stamp("2020-01-01T00:00:00+99:00"), None);
        // RFC 3339 §5.6 разрешает вместо «T» любой одиночный разделитель
        // (`t`, пробел), и `time` это принимает. XEP-0082 на разделитель
        // только указывает, поэтому принять шире — не значит ошибиться.
        assert_eq!(
            parse_xep0082_stamp("2020-01-01 00:00:00Z"),
            Some(1_577_836_800)
        );
    }

    /// То же через сеть: отложенная станция с локальным поясом обязана прийти
    /// со своей датой. Без даты она садится в ленту и в SQLite как «сейчас»,
    /// и помеченная докачкой строка выглядит живой.
    #[test]
    fn test_a_delayed_stanza_stamped_with_an_offset_keeps_its_time() {
        let delayed = message_from_xml(
            r#"<message xmlns='jabber:client' from='a@b' type='chat'>
                 <body>hi</body>
                 <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T03:00:00+03:00'/>
               </message>"#,
        );
        assert_eq!(
            extract_delay(&delayed),
            Some(1_577_836_800),
            "03:00 при +03:00 — это полночь по UTC"
        );
    }

    // -----------------------------------------------------------------------
    // Рекорды доставки в комнате (XEP-0184 §5.3)
    // -----------------------------------------------------------------------

    /// Комнатная станция не обязана просить подтверждение доставки: XEP-0184
    /// §5.3 не рекомендует `<request/>` в `type='groupchat'`, потому что ack
    /// приходит по одному от каждого участника — трафик в комнате кратен её
    /// населённости. Комната к тому же возвращает мою же станцию как есть, так
    /// что улетевший в комнату запрос возвращается мне самому и автоответ на
    /// него (см. `test_a_receipt_request_from_the_room_goes_unanswered`) бьёт
    /// приватным сообщением в меня же.
    #[test]
    fn test_a_room_stanza_does_not_ask_for_a_receipt() {
        let room = Jid::from_str("room@conf.test").expect("valid JID");
        let (msg, _) = body_message(&room, "Привет всем", &None, None, true, None);
        assert!(
            !has_receipt_request(&msg),
            "запрос рекорда в groupchat — по ack от каждого участника комнаты"
        );
    }

    /// В 1-на-1 запрос остаётся (XEP-0184 §5.1): правка не обязана вырезать
    /// подтверждение доставки из клиента целиком.
    #[test]
    fn test_a_personal_stanza_still_asks_for_a_receipt() {
        let to = Jid::from_str("alice@example.org").expect("valid JID");
        let (msg, _) = body_message(&to, "привет", &None, None, false, None);
        assert!(has_receipt_request(&msg), "в личном чате запрос подтверждений остаётся");
    }

    /// `<request xmlns='urn:xmpp:receipts'/>` — элемент, которым собеседник
    /// требует подтверждение доставки.
    fn receipt_request() -> minidom::Element {
        minidom::Element::builder("request", "urn:xmpp:receipts").build()
    }

    /// Комнатный `<request/>` обязан остаться без ответа. Рекорд собирается на
    /// автора станции, а автор комнатной реплики — `room@conf/nick`, и станция
    /// на такой адрес есть личное сообщение участнику (XEP-0045 §7.5).
    /// Значит, раньше одно чтение комнаты заводило приватную переписку: ответ
    /// улетал каждому, кто просит подтверждение, и отдельно мне самому —
    /// комната возвращает мою же станцию с моим `<request/>`. Личное
    /// сообщение с тем же элементом подтверждаться не перестает.
    #[test]
    fn test_a_receipt_request_from_the_room_goes_unanswered() {
        let occupant = Jid::from_str("room@conf.test/nerdanova").expect("valid JID");

        let mut in_room = Message::groupchat(Some(occupant.clone()));
        in_room.payloads.push(receipt_request());
        assert!(
            !should_answer_receipt(&in_room, ""),
            "ответ на комнатный запрос — приватное сообщение участнику комнаты"
        );

        let mut dm = Message::new(Some(occupant));
        dm.payloads.push(receipt_request());
        assert!(
            should_answer_receipt(&dm, "bob@test"),
            "личное сообщение с запросом обязано быть подтверждено"
        );
    }
    // -----------------------------------------------------------------------
    // (mam_fin_status — тесты в xep_0313::tests)
    // -----------------------------------------------------------------------

    // ------------------------------------------------------------------
    // XEP-0085 §5.4: тип исходящей станции чат-состояния
    // ------------------------------------------------------------------

    fn has_chat_state(msg: &Message, state: &str) -> bool {
        msg.payloads
            .iter()
            .any(|p| p.is(state, "http://jabber.org/protocol/chatstates"))
    }

    /// §5.4 п.3: «type» SHOULD быть `chat` для 1-на-1. Станция без атрибута —
    /// это `normal`, а §5.4 п.2 не рекомендует протокол для любых других типов:
    /// собеседник вправе не считать такое уведомлением.
    #[test]
    fn test_a_one_to_one_chat_state_leaves_as_a_chat_stanza() {
        let to = Jid::from_str("alice@example.org").unwrap();
        let msg = chat_state_message(&to, "composing", false);
        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Chat,
            "standalone-уведомление без @type читается получателем как normal"
        );
        assert!(
            msg.bodies.is_empty(),
            "уведомление не содержательное сообщение: пустой пузырь у собеседника"
        );
        assert!(has_chat_state(&msg, "composing"), "состояние в нагрузке");
    }

    /// XEP-0045 §7.4 и §17.2: станция в комнату без `type='groupchat'` —
    /// «a service MAY ignore … or reject them with a bad-request error». То
    /// есть «печатает…» из комнаты уезжает в пустоту или в ошибку.
    #[test]
    fn test_a_room_chat_state_leaves_as_a_groupchat_stanza() {
        let to = Jid::from_str("room@conf.example").unwrap();
        let msg = chat_state_message(&to, "paused", true);
        assert_eq!(
            msg.type_,
            xmpp_parsers::message::MessageType::Groupchat,
            "комната отбрасывает станцию без groupchat — уведомление не доходит"
        );
        assert!(has_chat_state(&msg, "paused"), "состояние в нагрузке");
    }

    // -----------------------------------------------------------------------
    // (mam_fin_status — тесты в xep_0313::tests)
    // -----------------------------------------------------------------------

    // ------------------------------------------------------------------
    // MAM forwarded (extract_mam_forwarded): крайние случаи
    // ------------------------------------------------------------------

    /// MAM-сообщение без delay — stamp = None.
    #[test]
    fn test_extract_mam_forwarded_without_delay() {
        let xml = r#"<message xmlns='jabber:client' from='server@example' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='m1'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' from='alice@example.org' type='chat'>
        <body>no delay</body>
      </message>
    </forwarded>
  </result>
</message>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        let result = extract_mam_forwarded(&msg).expect("should extract");
        let Archived { stamp, .. } = result;
        assert_eq!(stamp, None, "без delay stamp = None");
    }

    /// MAM-сообщение с внутренним <body/> — извлекается.
    #[test]
    fn test_extract_mam_forwarded_multiline_body() {
        let xml = r#"<message xmlns='jabber:client' from='server@example' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='m1'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <delay xmlns='urn:xmpp:delay' stamp='2020-06-15T10:00:00Z'/>
      <message xmlns='jabber:client' from='bob@example.org' type='chat'>
        <body>line 1
line 2
line 3</body>
      </message>
    </forwarded>
  </result>
</message>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        let result = extract_mam_forwarded(&msg).expect("should extract multiline");
        assert_eq!(result.body, "line 1\nline 2\nline 3");
    }

    /// <result/> без forwarded — не паника, а None.
    #[test]
    fn test_extract_mam_forwarded_result_without_forwarded_is_not_parsed() {
        let xml = r#"<message xmlns='jabber:client' from='server@example' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='empty'/>
</message>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert!(extract_mam_forwarded(&msg).is_none(),
            "result без forwarded -> None");
    }

    /// Сообщение не MAM — не паника, а None.
    #[test]
    fn test_extract_mam_forwarded_not_a_mam_message() {
        let xml = r#"<message xmlns='jabber:client' from='alice@example.org' type='chat'>
  <body>hello</body>
</message>"#;
        let elem: minidom::Element = xml.parse().unwrap();
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem).unwrap();
        let msg = Message::try_from(stanza).unwrap();
        assert!(extract_mam_forwarded(&msg).is_none(),
            "обычное сообщение не MAM -> None");
    }

    // ------------------------------------------------------------------
    // extract_mam_forwarded против XEP-0313 §4.2, XEP-0203, XEP-0359
    // ------------------------------------------------------------------

    /// Обёртка выкладки: одна станция внутри `<forwarded/>`.
    ///
    /// Внутренняя станция обязана несть `xmlns='jabber:client'` явно: `xmlns`
    /// на `<result/>` и `<forwarded/>` сбрасывает действующее пространство
    /// имён subtree, и станция «по наследству» приехала бы из ns форвардинга.
    /// Пример XEP-0313 §4.2 объявляет его именно так.
    fn archived(inner: &str, forwarded_children: &str) -> Message {
        archived_by("", inner, forwarded_children)
    }

    /// Та же обёртка, но с `id` у `<result/>` — именно там XEP-0313 §4.2 держит
    /// UID записи в архиве (`<stanza-id/>` — добавка, на которую клиент полагаться
    /// не имеет права).
    fn archived_by(result_id: &str, inner: &str, forwarded_children: &str) -> Message {
        let id = if result_id.is_empty() {
            String::new()
        } else {
            format!(" id='{result_id}'")
        };
        message_from_xml(&format!(
            r#"<message xmlns='jabber:client' from='archiver@example.org' type='normal'>
  <result xmlns='urn:xmpp:mam:2'{id}>
    <forwarded xmlns='urn:xmpp:forward:0'>
{forwarded_children}
{inner}
    </forwarded>
  </result>
</message>"#
        ))
    }

    /// Битый штамп не имеет права топить строку: XEP-0082 допускает на проводе
    /// что угодно, а потерянный текст хуже потерянной даты.
    #[test]
    fn t_archived_with_an_unparsable_stamp_keeps_the_text() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>\
             <body>выживи</body></message>",
            "      <delay xmlns='urn:xmpp:delay' stamp='2020-13-45T99:00:00Z'/>",
        );
        let found = extract_mam_forwarded(&msg).expect("строка обязана остаться");
        assert_eq!(found.body, "выживи");
        assert_eq!(
            found.stamp, None,
            "дата, которую XEP-0082 не описывает, не превращается в «сейчас»"
        );
    }

    /// Транспорт с локальным поясом шлёт числовое смещение — законная форма
    /// XEP-0082, и вчерашняя станция не обязана молодеть на три часа.
    #[test]
    fn t_archived_reads_a_stamp_with_a_numeric_offset() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>\
             <body>привет</body></message>",
            "      <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T03:00:00+03:00'/>",
        );
        let found = extract_mam_forwarded(&msg).expect("должно разбираться");
        assert_eq!(
            found.stamp,
            Some(1_577_836_800),
            "03:00+03:00 — полночь по Гринвичу"
        );
    }

    /// `<delay/>` из чужого пространства имён — не дата (XEP-0203 называет
    /// свой ns, и читать произвольный атрибут значит выдумывать время).
    #[test]
    fn t_archived_ignores_a_delay_from_a_foreign_namespace() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>\
             <body>тело</body></message>",
            "      <delay xmlns='urn:example:delay' stamp='2020-01-01T00:00:00Z'/>",
        );
        let found = extract_mam_forwarded(&msg).expect("тело на месте");
        assert_eq!(found.stamp, None, "чужой ns — не XEP-0203");
    }

    /// Клиент говорит по mam:2. Ответ архива в mam:1 — не наша выкладка:
    /// запрос мы такой не слали, и принимать его за свою страницу значит
    /// смешать два протокола в одном буфере.
    #[test]
    fn t_archived_of_an_older_mam_version_is_not_ours() {
        let msg = message_from_xml(
            r#"<message xmlns='jabber:client' from='archiver@example.org' type='normal'>
  <result xmlns='urn:xmpp:mam:1' id='old'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' from='alice@example.org' type='chat'>
        <body>из прошлого</body></message>
    </forwarded>
  </result>
</message>"#,
        );
        assert!(
            extract_mam_forwarded(&msg).is_none(),
            "mam:1 не разбирается как mam:2"
        );
    }

    /// `<forwarded/>` обязано несть ns XEP-0297, иначе это произвольный элемент.
    #[test]
    fn t_archived_requires_the_forwarding_namespace() {
        let msg = message_from_xml(
            r#"<message xmlns='jabber:client' from='archiver@example.org' type='normal'>
  <result xmlns='urn:xmpp:mam:2' id='x'>
    <forwarded xmlns='urn:example:forward'>
      <message xmlns='jabber:client' from='alice@example.org' type='chat'>
        <body>не то</body></message>
    </forwarded>
  </result>
</message>"#,
        );
        assert!(
            extract_mam_forwarded(&msg).is_none(),
            "forwarded без urn:xmpp:forward:0 — не форвардинг (XEP-0297 §2)"
        );
    }

    /// Та же станция, но застрявшая в действующем ns форвардинга (сервер
    /// забыл объявить `jabber:client`), — не сообщение ленты: по разбору это
    /// произвольный элемент, и принять его за чат значит показать содержимое
    /// неизвестного расширения.
    #[test]
    fn t_archived_station_must_declare_the_client_namespace() {
        let msg = archived(
            "      <message from='alice@example.org' type='chat'><body>без ns</body></message>",
            "",
        );
        assert!(
            extract_mam_forwarded(&msg).is_none(),
            "XEP-0313 §4.2 объявляет `xmlns='jabber:client'` на внутренней станции \
             именно потому, что действующий ns здесь — urn:xmpp:forward:0"
        );
    }

    /// `<forwarded/>` по XEP-0297 способен увезти любую станцию (о не-сообщениях
    /// XEP-0313 §6.1 говорит только «store the `<body>` elements of a stanza»,
    /// то есть молчит о `<iq/>` и `<presence/>`). Станция без `<message/>`
    /// внутри — не строка ленты, а не ошибка разбора.
    #[test]
    fn t_archived_iq_result_is_not_a_chat_line() {
        let msg = archived(
            concat!(
                "      <iq xmlns='jabber:client' type='result' id='x-1'>",
                "<query xmlns='jabber:iq:version'/></iq>"
            ),
            "      <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>",
        );
        assert!(
            extract_mam_forwarded(&msg).is_none(),
            "архивный `<iq/>` не имеет права притворяться сообщением"
        );
    }

    /// `type='error'` в архиве — отказ, переживший выкладку: ленте важно
    /// показать его ошибкой, а не обычным чатом.
    #[test]
    fn t_archived_error_stays_an_error() {
        let msg = archived(
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='error' id='e-1'>",
                "<error type='modify'><not-acceptable xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/>",
                "</error></message>"
            ),
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("отказ тоже архивируется");
        assert_eq!(
            found.type_,
            xmpp_parsers::message::MessageType::Error,
            "иначе выгруженный отказ приедет в ленту обычным сообщением"
        );
        assert!(found.body.is_empty(), "у отказа нет `<body/>`");
    }

    /// Станция без `<body/>` (только `<subject/>`, только отметка прочтения) —
    /// пустая строка, а не отказ разбора: направление и дату всё равно надо
    /// знать.
    #[test]
    fn t_archived_without_a_body_is_empty_not_lost() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>\
             <subject>тема</subject></message>",
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("станция без тела разборна");
        assert_eq!(found.body, "");
    }

    /// Собственная копия в архиве: автор — я сам, собеседник живёт в `to`.
    #[test]
    fn t_archived_own_copy_carries_the_recipient() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='me@example.org/ноут' \
             to='alice@example.org' type='chat'><body>я сам</body></message>",
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("копия своей станции");
        assert_eq!(
            found.to.as_ref().map(|j| j.to_string()).as_deref(),
            Some("alice@example.org"),
            "без `to` моя реплика уехала бы в буфер к самому себе"
        );
    }

    /// Комнатная строка никуда не адресована: адресат — сама комната, он в
    /// `from`. Отсутствие `to` — норма, а не битая станция.
    #[test]
    fn t_archived_room_line_needs_no_recipient() {
        let msg = archived(
            "      <message xmlns='jabber:client' from='room@conference.example/ник' \
             type='groupchat'><body>всем привет</body></message>",
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("комнатная строка");
        assert_eq!(found.to, None);
        assert_eq!(
            found.type_,
            xmpp_parsers::message::MessageType::Groupchat
        );
    }

    /// Строка без автора битая, но следующая в том же `<forwarded/>` — нет:
    /// выходить из функции на первой же из них значило терять половину страницы.
    #[test]
    fn t_archived_line_without_a_sender_does_not_hide_the_next_one() {
        let msg = archived(
            concat!(
                "      <message xmlns='jabber:client' type='chat'>",
                "<body>без автора</body></message>",
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>",
                "<body>цела</body></message>"
            ),
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("вторую строку искать обязаны");
        assert_eq!(found.body, "цела");
        assert_eq!(found.from.to_string(), "alice@example.org");
    }

    /// XEP-0313 §4.2: «The result messages MUST contain a `<result/>` element with
    /// an `id` attribute that gives the current message's archive UID (archived
    /// messages MAY also contain a XEP-0359 `<stanza-id>` element, but clients
    /// MUST NOT depend on it)». Сервер, положивший ключ только в `@id` обёртки,
    /// не обязан оставить строку без ключа дедупликации.
    #[test]
    fn t_archived_reads_the_uid_from_the_result_wrapper() {
        let msg = archived_by(
            "uid-77",
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>",
                "<body>из архива</body></message>"
            ),
            "      <delay xmlns='urn:xmpp:delay' stamp='2020-01-01T00:00:00Z'/>",
        );
        let found = extract_mam_forwarded(&msg).expect("выкладка разобрана");
        assert_eq!(
            found.ids,
            vec![("uid-77".to_string(), IdKind::Result)],
            "ключ дедупликации обязан браться из `<result id/>` — `<stanza-id/>` \
             в этой выкладке нет вовсе"
        );
    }

    /// Идентификаторов у архивной строки три сорта: UID записи из `@id` обёртки
    /// `<result/>` и `<stanza-id/>` рядом с `<forwarded/>` (оба — ключи архива,
    /// IdKind::Result), плюс `@id`/`<origin-id/>` самой станции. Разные сорта не
    /// сливаются, повтор значения внутри сорта не удваивается.
    #[test]
    fn t_archived_keeps_the_archive_id_apart_from_the_stanza_id() {
        let msg = archived_by(
            "выкладка-1",
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat' \
                 id='живой-1'>",
                "<origin-id xmlns='urn:xmpp:sid:0' id='живой-1'/>",
                "<body>тело</body></message>"
            ),
            "      <stanza-id xmlns='urn:xmpp:sid:0' by='archiver@example.org' id='архив-9'/>",
        );
        let found = extract_mam_forwarded(&msg).expect("id обязаны дожить");
        assert_eq!(
            found.ids,
            vec![
                ("выкладка-1".to_string(), IdKind::Result),
                ("архив-9".to_string(), IdKind::Result),
                ("живой-1".to_string(), IdKind::Origin),
            ],
            "`<stanza-id/>` архива и `@id` станции — разные ключи дедупликации; \
             повтор `origin-id` не удваивает их"
        );
    }

    /// `<origin-id/>` в чужом ns — не идентификатор: пустой `@id` и чужой
    /// `<origin-id/>` не оставляют станции ни одного ключа.
    #[test]
    fn t_archived_empty_id_is_not_an_id() {
        let msg = archived(
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat' \
                 id='   '>",
                "<origin-id xmlns='urn:example:sid' id='чужой'/>",
                "<body>тело</body></message>"
            ),
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("станция разборна");
        assert!(
            found.ids.is_empty(),
            "пробельный `@id` не ключ, а чужой ns не XEP-0359: {:?}",
            found.ids
        );
    }

    // -----------------------------------------------------------------------
    // XEP-0334 hints на пути в историю
    // -----------------------------------------------------------------------

    /// Отправитель сказал `<no-store/>` — архивная копия этой станции не имеет
    /// права осесть в нашей базе: XEP-0334 §2 обязывает получателя не хранить
    /// помеченную станцию, а `<forwarded/>` переносит подсказку дословно.
    #[test]
    fn t_archived_carries_the_no_store_hint() {
        let msg = archived(
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>",
                "<no-store xmlns='urn:xmpp:hints'/>",
                "<body>не сохраняй меня</body></message>"
            ),
            "",
        );
        let found = extract_mam_forwarded(&msg).expect("выкладка разобрана");
        assert!(found.no_store, "подсказка обязана дожить до решения о записи");

        let plain = archived(
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>",
                "<body>обычная</body></message>"
            ),
            "",
        );
        assert!(
            !extract_mam_forwarded(&plain).expect("разобрана").no_store,
            "без подсказки история работает как работала"
        );
    }

    /// `<no-permanent-store/>` — другая подсказка (хранить можно, но не вечно),
    /// под `<no-store/>` её подводить нельзя.
    #[test]
    fn t_archived_no_permanent_store_is_not_no_store() {
        let msg = archived(
            concat!(
                "      <message xmlns='jabber:client' from='alice@example.org' type='chat'>",
                "<no-permanent-store xmlns='urn:xmpp:hints'/>",
                "<body>можно, но не вечно</body></message>"
            ),
            "",
        );
        assert!(
            !extract_mam_forwarded(&msg).expect("разобрана").no_store,
            "XEP-0334 §2 определяет четыре разные подсказки — читаем ровно одну"
        );
    }

    // -----------------------------------------------------------------------
    // search_items
    // -----------------------------------------------------------------------

    #[test]
    fn test_search_items_returns_formatted_results() {
        let (history, _dir) = mock_history();
        let _ = store_message(
            &history,
            "me@test",
            "them@test",
            "hello world",
            Direction::Outgoing,
            None,
            &[],
            &Author::UNKNOWN,
        );

        let items = search_items(&history, "hello");
        assert!(!items.is_empty(), "должен найти hello");
        assert_eq!(items[0].body, "hello world");
        assert!(items[0].body_hl.contains('\x01'), "body_hl с маркерами");
    }

    #[test]
    fn test_search_items_with_filter() {
        let (history, _dir) = mock_history();
        let _ = store_message(
            &history,
            "me@test",
            "alice@test",
            "chat with alice",
            Direction::Incoming,
            None,
            &[],
            &Author::UNKNOWN,
        );
        let _ = store_message(
            &history,
            "me@test",
            "bob@test",
            "chat with bob",
            Direction::Incoming,
            None,
            &[],
            &Author::UNKNOWN,
        );

        // Фильтр отфильтровывается из запроса: search_items сам парсит
        let items = search_items(&history, "from:alice@test chat");
        assert_eq!(items.len(), 1, "только alice: {items:?}");
        assert_eq!(items[0].jid_remote, "alice@test");
    }

    #[test]
    fn test_cache_key_differentiates_queries() {
        let q1 = "hello";
        let q2 = "world";
        let f = SearchFilter::default();
        assert_ne!(cache_key(q1, &f), cache_key(q2, &f), "разные запросы — разные ключи");

        let f_from = SearchFilter { from_jid: Some("alice@t".into()), ..Default::default() };
        assert_ne!(cache_key(q1, &f), cache_key(q1, &f_from), "разные фильтры — разные ключи");
    }

    /// Поисковый кеш срабатывает при повторном запросе.
    #[test]
    fn test_search_cache_hits_on_repeat() {
        // Сбрасываем кеш
        SEARCH_CACHE.lock().unwrap().invalidate();

        let (history, _dir) = mock_history();
        let _ = store_message(
            &history,
            "me@test",
            "them@test",
            "cacheable result",
            Direction::Incoming,
            None,
            &[],
            &Author::UNKNOWN,
        );

        // Первый запрос — промах кеша, читает из БД
        let first = search_items(&history, "cacheable");
        assert_eq!(first.len(), 1);

        // Второй запрос — должен попасть в кеш
        let second = search_items(&history, "cacheable");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].body, first[0].body);
    }

    /// `/rawxml` показывает станцию человеку, а на проводе у неё нет XML:
    /// `tokio-xmpp` отдаёт уже разобранный `Stanza`. Значит, журнал обязан
    /// уметь собрать его обратно — иначе вкладка `⚙` показала бы
    /// `Message { bodies: {"": "привет"} … }` вместо протокола.
    #[test]
    fn test_a_stanza_is_rendered_back_to_xml_for_the_log() {
        let from = xmpp_parsers::jid::Jid::from(
            "buddy@example.org"
                .parse::<xmpp_parsers::jid::BareJid>()
                .unwrap(),
        );
        let mut msg = xmpp_parsers::message::Message::new(Some(from));
        msg.bodies.insert(
            xmpp_parsers::message::Lang::default(),
            "привет\nмирок".to_string(),
        );

        let xml = stanza_to_text(&xmpp_parsers::stanza::Stanza::Message(msg));

        assert!(xml.starts_with("<message"), "ожидался тег станции: {xml}");
        assert!(xml.contains("привет"), "тело станции потерялось: {xml}");
        assert!(
            !xml.contains('\n'),
            "переносы внутри текста обязаны быть показаны, а не размечены строками буфера: {xml:?}"
        );
    }

    /// Пустая станция — не повод для паники: журнал обязан показать хотя бы
    /// открывающий тег, а не обронить станцию молча.
    #[test]
    fn test_an_empty_stanza_still_prints_its_tag() {
        let xml = stanza_to_text(&xmpp_parsers::stanza::Stanza::Message(
            xmpp_parsers::message::Message::new(None),
        ));
        assert!(xml.starts_with("<message"), "{xml}");
        assert!(
            xml.ends_with("/>") || xml.ends_with("</message>"),
            "станция обязана быть напечатана целиком: {xml}"
        );
    }

    /// `<iq type='error'/>` с провода не имеет `payload`: причина живёт в
    /// разобранном `StanzaError` (см. `util::extract_iq_error_text`). Прежняя
    /// ветка требовала `payload: Some(..)` и не срабатывала никогда — отказ
    /// сервера не снимал ожидающий слот, и `/upload` вечно висел на
    /// «Requesting upload slot…».
    #[tokio::test]
    async fn отказ_сервера_без_полезной_нагрузки_снимает_ожидающий_слот() {
        let station: xmpp_parsers::iq::Iq = "<iq type='error' id='upload-0' \
             to='me@example.org/tui' xmlns='jabber:client'>\
             <error type='cancel'><service-unavailable \
             xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/></error></iq>"
            .parse::<minidom::Element>()
            .expect("станция корректна")
            .try_into()
            .expect("Iq разбирается");

        let mut ft = xep_0363::FtState::new();
        ft.pending_slots.insert(
            "upload-0".to_string(),
            xep_0363::PendingSlot {
                filename: "снимок.png".into(),
                file_size: 70,
                mime_type: "image/png".into(),
                data: std::sync::Arc::new(vec![0u8; 70]),
                peer: None,
            },
        );
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();

        let handled = handle_ft_iq(&station, "upload-0", &tx, &mut ft).await;

        assert!(handled, "отказ по id upload-0 обязан быть обработан, а не проглочен");
        assert!(
            !ft.pending_slots.contains_key("upload-0"),
            "ожидающий слот обязан быть снят, иначе загрузка зависнет навсегда"
        );
        let reason = match rx.try_recv() {
            Ok(XmppEvent::FileTransfer(xep_0363::FtEvent::UploadSlotFailed { error, .. })) => {
                error.to_string()
            }
            other => panic!("ожидался UploadSlotFailed, получено {other:?}"),
        };
        assert!(
            reason.contains("service-unavailable"),
            "в причине обязан звучать отказ сервера: {reason}"
        );
    }

    /// HTTP-сервер, который на любой запрос отвечает 307 на самого себя и
    /// считает принятые запросы. Нужен ровно один факт: сколько раз к нему
    /// пришли.
    ///
    /// `Connection: close` здесь обязателен, а не вежлив: с keep-alive второй
    /// запрос ушёл бы по тому же соединению, счётчик подключений молчал бы и при
    /// проглоченном редиректе, и тест был бы зелёным ни о чём.
    struct RedirectServer {
        addr: std::net::SocketAddr,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<usize>>,
    }

    impl RedirectServer {
        fn start() -> Self {
            use std::io::{Read, Write};
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;

            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("порт свободен");
            let addr = listener.local_addr().expect("адрес известен");
            listener.set_nonblocking(true).expect("accept неблокирующий");
            let stop = Arc::new(AtomicBool::new(false));
            let watcher = stop.clone();
            let handle = std::thread::spawn(move || {
                let mut served = 0usize;
                let poll = std::time::Duration::from_millis(5);
                while !watcher.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            served += 1;
                            // Запрос надо вычитать: на незакрытый поток клиент
                            // отвечает сбросом, и код ошибки скрыл бы, что до
                            // сервера всё-таки доехали.
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf);
                            let reply = format!(
                                "HTTP/1.1 307 Temporary Redirect\r\n\
                                 Location: http://{addr}/steal\r\n\
                                 Content-Length: 0\r\n\
                                 Connection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(reply.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(poll);
                        }
                        Err(_) => break,
                    }
                }
                served
            });
            Self { addr, stop, handle: Some(handle) }
        }

        /// Слот, чей PUT-адрес указывает на этот сервер. `http` на loopback —
        /// единственный http, который политика слотов считает своим (стенд).
        fn slot(&self) -> xep_0363::UploadSlot {
            xep_0363::UploadSlot {
                put_url: format!("http://{}/put", self.addr),
                get_url: format!("http://{}/get/снимок.png", self.addr),
                headers: vec![],
            }
        }

        /// Сколько запросов принял сервер. Останавливать обязан вызывающий —
        /// иначе нитка переживёт тест.
        fn served(self) -> usize {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.handle.expect("нитка на месте").join().expect("нитка не паникует")
        }
    }

    /// Дефолтная политика reqwest — следовать редиректам, а 307 сохраняет и
    /// метод, и тело: слот, который отвечает 307, уводит файл на адрес, который
    /// мы не проверяли и не выбирали (F5).
    #[tokio::test]
    async fn put_не_делает_второго_запроса_на_редирект() {
        let server = RedirectServer::start();
        let slot = server.slot();
        let _ = perform_http_put(&slot, "тело файла".as_bytes(), "text/plain", &[]).await;
        assert_eq!(
            server.served(),
            1,
            "PUT обязан остановиться на ответе слота, а не догонять 307"
        );
    }

    #[tokio::test]
    async fn put_на_редирект_объясняет_отказ_а_не_молчит() {
        let server = RedirectServer::start();
        let slot = server.slot();
        let err = perform_http_put(&slot, "тело файла".as_bytes(), "text/plain", &[])
            .await
            .expect_err("307 — не успех загрузки");
        let text = err.to_string();
        let _ = server.served();
        assert!(
            text.contains("редирект"),
            "3xx без тела выглядит как пустая ошибка, а отказ надо называть: {text}"
        );
    }
}
