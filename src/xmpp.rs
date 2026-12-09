//! XMPP-ядро: подключение, SASL, приём/отправка станз.
//!
//! Использует tokio-xmpp 6.0.0 — низкоуровневый XMPP-стек.
//! Цикл событий: client.next().await → Event::Online | Stanza | Disconnected.
//!
//! Ссылки:
//!   - echo_bot.rs: https://gitlab.com/xmpp-rs/xmpp-rs/-/blob/main/tokio-xmpp/examples/echo_bot.rs
//!   - docs: https://docs.rs/tokio-xmpp/6.0.0/tokio_xmpp/

use futures::stream::StreamExt;
use std::collections::HashSet;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_xmpp::{connect::DnsConfig, xmlstream::Timeouts, Client, Event};
use xmpp_parsers::{
    iq::{Iq, IqHeader, IqPayload},
    jid::{BareJid, Jid},
    message::{Lang, Message},
    mood::{MoodEnum as MoodVariant, Text as MoodText},
    ns,
    presence::{Presence, Show as PresenceShow, Type as PresenceType},
    stanza::Stanza,
};

use crate::config::AccountConfig;
use crate::history::{Direction, History};
use crate::openpgp::{build_ox_element, extract_ox_payload, OxManager};

// ---------------------------------------------------------------------------
// События для TUI
// ---------------------------------------------------------------------------

/// Событие XMPP, поступающее в TUI.
#[derive(Debug)]
pub enum XmppEvent {
    Connected { jid: String },
    Disconnected(String),
    /// Сообщение, опционально с оригинальным Unix timestamp из MAM delay.
    Message(Message, Jid, Option<i64>),
    Presence(Presence, Jid),
    Iq(Iq),
    RoomMessage { room: String, nick: String, body: String },
    /// Присутствие участника комнаты. `jid`/`affiliation`/`role` — из
    /// `<item/>` нагрузки `muc#user`; `None`, если сервер их не прислал
    /// (`jid` в анонимной комнате не виден никому, кроме модераторов).
    RoomPresence {
        room: String,
        nick: String,
        available: bool,
        jid: Option<String>,
        affiliation: Option<String>,
        role: Option<String>,
    },
    ChatState { from: Jid, state: String },
    /// Подтверждение доставки (XEP-0184).
    MessageReceipt { id: String, from: Jid },
    /// Результат поиска по истории. `query` — строка запроса: по ней
    /// TUI находит буфер, который этот запрос задал. `None` — служебная
    /// строка, к поиску не относящаяся (например, завершение MAM-проигрывания);
    /// ей место в статус-буфере.
    SearchResult { query: Option<String>, results: Vec<String> },
    /// Настроение контакта (XEP-0107).
    MoodReceived { from: Jid, mood: String, text: Option<String> },
    /// Результат OX-верификации входящего сообщения (XEP-0373).
    OxSignature { from: Jid, valid: bool, fingerprint: Option<String> },
    /// Статус Stream Management (XEP-0198).
    SmStatus { active: bool, resumed: bool },
    /// Статус OpenPGP для XMPP (XEP-0373).
    OxStatus { active: bool },
    Error(String),
}

// ---------------------------------------------------------------------------
// Команды управления XMPP-соединением
// ---------------------------------------------------------------------------

/// Команда из TUI в XMPP-задачу.
#[derive(Debug)]
pub enum XmppCommand {
    SendMessage { to: Jid, body: String },
    SendStanza(Stanza),
    SendChatState { to: Jid, state: String },
    JoinRoom { room: String, nick: String },
    LeaveRoom { room: String },
    /// Поиск по истории сообщений.
    Search { query: String },
    /// Установить настроение (XEP-0107).
    /// `mood: None` — очистить, `Some("happy")` — установить.
    SetMood { mood: Option<String>, text: Option<String> },
    /// Опубликовать OX публичный ключ через PEP (XEP-0373 §4).
    PublishOxKey,
    Disconnect,
}

/// Кэш публичных ключей контактов (BareJid → ASCII-armored public key).
type OxKeyCache = std::collections::HashMap<xmpp_parsers::jid::BareJid, String>;

// ---------------------------------------------------------------------------
// XmppClient — публичный интерфейс
// ---------------------------------------------------------------------------

/// XMPP-клиент. Запускается в отдельной tokio-задаче.
pub struct XmppClient {
    pub cmd_tx: mpsc::UnboundedSender<XmppCommand>,
}

impl XmppClient {
    /// Создать и запустить XMPP-клиент для заданного аккаунта.
    pub fn spawn(
        account: AccountConfig,
        password: String,
        history: Arc<Mutex<History>>,
    ) -> (Self, mpsc::UnboundedReceiver<XmppEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            if let Err(e) = run(account, password, &event_tx, cmd_rx, history).await {
                let msg = format!("XMPP task failed: {e}");
                tracing::error!("{msg}");
                let _ = event_tx.send(XmppEvent::Error(msg));
            }
        });

        (Self { cmd_tx }, event_rx)
    }
}

// ---------------------------------------------------------------------------
// Внутренняя реализация
// ---------------------------------------------------------------------------

/// Разрешить пароль: выполнить `password_command`.
#[allow(dead_code)]
fn resolve_password(cmd: &[String]) -> Result<String, Box<dyn std::error::Error>> {
    if cmd.is_empty() {
        return Err("password_command is empty".into());
    }
    let out = std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .output()?;
    if !out.status.success() {
        return Err(format!("password_command exited with {}", out.status).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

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
fn build_client(account: &AccountConfig, jid: Jid, password: &str) -> Client {
    let dns = dns_config(&account.network, jid.domain().as_ref());
    let timeouts = Timeouts::default();
    match account.network.tls {
        crate::config::TlsPolicy::Required
        | crate::config::TlsPolicy::Opportunistic => Client::new_starttls(jid, password, dns, timeouts),
        crate::config::TlsPolicy::Disabled => Client::new_plaintext(jid, password, dns, timeouts),
    }
}

/// TLS-политика, о которой пользователь должен узнать не из журнала:
/// `XmppEvent::Error` рисуется в статус-буфере как `⚠ …`.
fn warn_about_tls(policy: &crate::config::TlsPolicy, event_tx: &mpsc::UnboundedSender<XmppEvent>) {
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
}

/// Основной цикл XMPP-соединения.
///
/// 1. Получает пароль
/// 2. Создаёт клиента по `account.network` (`build_client`) — без `.await`
/// 3. В цикле обрабатывает события и команды
/// 4. При разрыве — переподключается с экспоненциальной задержкой
/// Счётчик для ID ping-запросов (чтобы не тащить fastrand).
static PING_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn run(
    account: AccountConfig,
    password: String,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    mut cmd_rx: mpsc::UnboundedReceiver<XmppCommand>,
    history: Arc<Mutex<History>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bare_jid: BareJid = account.jid.parse()?;
    let connect_jid = connection_jid(&bare_jid, account.resource.as_deref())?;
    warn_about_tls(&account.network.tls, event_tx);

    // OX (XEP-0373) — инициализация
    let ox_enabled = account.openpgp.enabled;
    let mut ox_manager: Option<OxManager> = if ox_enabled {
        match OxManager::open() {
            Ok(mut mgr) => {
                if let Err(e) = mgr.ensure_key() {
                    tracing::warn!("OX key setup failed: {e}");
                }
                Some(mgr)
            }
            Err(e) => {
                tracing::warn!("OX init failed: {e}");
                None
            }
        }
    } else {
        None
    };
    let mut ox_key_cache: OxKeyCache = OxKeyCache::new();

    // Основной reconnect-цикл
    #[allow(unused_assignments)]
    let mut retry_delay = std::time::Duration::from_secs(1);
    const MAX_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(120);
    const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(180); // XEP-0199 keepalive

    loop {
        // Клиент собирается на каждой попытке: сам он одноразовый, а DNS (happy
        // eyeballs), TLS, SASL, bind и SM настраиваются из account.network.
        let mut client = build_client(&account, connect_jid.clone(), &password);

        // Полным JID с ресурсом: иначе по логу не проверить, подхватился ли
        // `account.resource` — а в <bind/> уходит именно он.
        tracing::info!("Connecting as {}", connect_jid);

        // Таймер keepalive ping
        let mut ping_interval = tokio::time::interval(PING_INTERVAL);
        // Сброс первого тика: не пинговать сразу после коннекта
        ping_interval.reset();

        // Цикл событий: XMPP-события + команды из TUI
        // Текущее настроение (XEP-0107), сохраняем между командами внутри соединения
        let mut current_mood: Option<(MoodVariant, Option<String>)> = None;
        // Флаг: хоть раз успешно подключились в этой итерации reconnect-цикла
        let mut ever_been_online = false;
        // Комнаты, в которые входили в этой сессии. Запасной опознователь
        // MUC-присутствия на случай сервера, который не приложил `muc#user`.
        let mut joined_rooms: HashSet<BareJid> = HashSet::new();

        'connection: loop {
            tokio::select! {
                event = client.next() => {
                    match event {
                        Some(event) => {
                            let is_online = event.is_online();
                            let was_resumed = matches!(&event,
                                tokio_xmpp::Event::Online { resumed: true, .. }
                            );

                            if !handle_event(event, &mut client, event_tx, &history, &account.jid, &account.mam, ox_manager.as_ref(), &mut ox_key_cache, &joined_rooms).await {
                                // Отключены — выходим из connection loop для reconnect
                                if is_online && was_resumed {
                                    tracing::info!("SM resume failed, reconnecting fresh");
                                }
                                break 'connection;
                            }

                            // После успешного Event::Online — сброс backoff и авто-публикация OX
                            if is_online {
                                ever_been_online = true;
                                if account.openpgp.auto_publish {
                                    if let Some(ref mgr) = ox_manager {
                                        publish_ox_key(&mut client, mgr).await;
                                    }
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
                    // Keepalive ping (XEP-0199)
                    let ping_payload = minidom::Element::builder("ping", "urn:xmpp:ping")
                        .build();
                    let ping_ns = PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let header = xmpp_parsers::iq::IqHeader {
                        from: None,
                        to: None,
                        id: format!("ping-{ping_ns}"),
                    };
                    let ping_iq = xmpp_parsers::iq::Iq::assemble(
                        header,
                        xmpp_parsers::iq::IqPayload::Get(ping_payload),
                    );
                    if let Err(e) = client.send_stanza(ping_iq.into()).await {
                        tracing::warn!("Keepalive ping failed: {e}");
                        break 'connection;
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(XmppCommand::SendMessage { to, body }) => {
                            send_message(&mut client, &to, &body, &current_mood, ox_manager.as_ref()).await;
                            store_outgoing(&history, &account.jid, &to.to_string(), &body);
                        }
                        Some(XmppCommand::SendStanza(stanza)) => {
                            if let Err(e) = client.send_stanza(stanza).await {
                                tracing::error!("send_stanza failed: {e}");
                            }
                        }
                        Some(XmppCommand::SendChatState { to, state }) => {
                            send_chat_state(&mut client, &to, &state).await;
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
                        Some(XmppCommand::JoinRoom { room, nick }) => {
                            // MUC join: presence + muc#user
                            let full_jid = format!("{room}/{nick}");
                            if let Ok(to) = Jid::from_str(&full_jid) {
                                joined_rooms.insert(to.to_bare());
                                let mut pres = Presence::new(PresenceType::None);
                                pres.to = Some(to);
                                // Добавляем <x xmlns='http://jabber.org/protocol/muc'/>
                                let muc_elem = minidom::Element::builder(
                                    "x", "http://jabber.org/protocol/muc"
                                ).build();
                                pres.payloads.push(muc_elem);
                                if let Err(e) = client.send_stanza(pres.into()).await {
                                    tracing::error!("MUC join failed: {e}");
                                } else {
                                    tracing::info!("Joined MUC {room} as {nick}");
                                }
                            }
                        }
                        Some(XmppCommand::LeaveRoom { room }) => {
                            // MUC leave: unavailable presence
                            if let Ok(to) = Jid::from_str(&room) {
                                joined_rooms.remove(&to.to_bare());
                                let mut pres = Presence::new(PresenceType::Unavailable);
                                pres.to = Some(to);
                                if let Err(e) = client.send_stanza(pres.into()).await {
                                    tracing::error!("MUC leave failed: {e}");
                                } else {
                                    tracing::info!("Left MUC {room}");
                                }
                            }
                        }
                        Some(XmppCommand::Search { query }) => {
                            let results = {
                                let history = history.lock().unwrap();
                                match history.search(&query, 50) {
                                    Ok(msgs) => msgs,
                                    Err(e) => {
                                        tracing::error!("Search failed: {e}");
                                        let _ = event_tx.send(XmppEvent::SearchResult {
                                            query: Some(query.clone()),
                                            results: vec![format!("⚠ Search error: {e}")],
                                        });
                                        continue;
                                    }
                                }
                            };
                            if results.is_empty() {
                                let _ = event_tx.send(XmppEvent::SearchResult {
                                    query: Some(query.clone()),
                                    results: vec![format!("🔍 No results for '{query}'")],
                                });
                            } else {
                                let mut lines = vec![
                                    format!("🔍 Search results for '{query}' ({}):", results.len()),
                                    String::new(),
                                ];
                                for msg in &results {
                                    let dir = match msg.direction {
                                        Direction::Incoming => "→",
                                        Direction::Outgoing => "←",
                                    };
                                    let ts = format_ts(msg.timestamp);
                                    lines.push(format!("  {dir} [{ts}] {}: {}", msg.jid_remote, msg.body));
                                }
                                let _ = event_tx.send(XmppEvent::SearchResult {
                                    query: Some(query.clone()),
                                    results: lines,
                                });
                            }
                        }
                        Some(XmppCommand::Disconnect) | None => {
                            client.send_end().await?;
                            let _ = event_tx.send(XmppEvent::Disconnected(
                                "Shutting down".into()
                            ));
                            return Ok(());
                        }
                        Some(XmppCommand::PublishOxKey) => {
                            if let Some(ref mgr) = ox_manager {
                                publish_ox_key(&mut client, mgr).await;
                            } else {
                                let _ = event_tx.send(XmppEvent::Error(
                                    "OX not enabled for this account".into()
                                ));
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

/// Обработать событие от tokio-xmpp. Возвращает true, если поток жив.
async fn handle_event(
    event: Event,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    history: &Arc<Mutex<History>>,
    local_jid: &str,
    mam_config: &crate::config::MamConfig,
    ox_manager: Option<&OxManager>,
    ox_key_cache: &mut OxKeyCache,
    joined_rooms: &HashSet<BareJid>,
) -> bool {
    match event {
        Event::Online { bound_jid, resumed, .. } => {
            let _ = event_tx.send(XmppEvent::Connected {
                jid: bound_jid.to_string(),
            });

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
            // Пробрасываем OX-статус в TUI
            let _ = event_tx.send(XmppEvent::OxStatus {
                active: ox_manager.is_some(),
            });

            // Отправляем присутствие «available для чата»
            let mut pres = Presence::new(PresenceType::None);
            pres.show = Some(PresenceShow::Chat);
            if let Err(e) = client.send_stanza(pres.into()).await {
                tracing::error!("Failed to send presence: {e}");
            }

            // MAM (XEP-0313): запрос истории
            if mam_config.enabled {
                if let Ok(bare) = local_jid.parse::<xmpp_parsers::jid::BareJid>() {
                    if let Err(e) = request_mam(client, mam_config, &bare).await {
                        tracing::warn!("MAM request failed (server may not support it): {e}");
                    }
                } else {
                    tracing::warn!("Cannot parse local JID for MAM query");
                }
            }

            // Carbons (XEP-0280): включить пересылку сообщений с других ресурсов
            if let Err(e) = enable_carbons(client).await {
                tracing::warn!("Carbons enable failed (server may not support it): {e}");
            }

            true
        }
        Event::Stanza(stanza) => {
            // Stanza — это enum из xmpp-parsers:
            //   Stanza::Message(Message)
            //   Stanza::Presence(Presence)
            //   Stanza::Iq(Iq)
            match stanza {
                Stanza::Message(msg) => {
                    // MAM (XEP-0313) archived message?
                    if let Some((orig_from, orig_type, body, stamp)) = extract_mam_forwarded(&msg) {
                        let archived_groupchat =
                            orig_type == xmpp_parsers::message::MessageType::Groupchat;
                        if stores_in_history(archived_groupchat, mam_config.log_muc) {
                            store_incoming(history, local_jid, &orig_from.to_string(), &body);
                        }
                        if archived_groupchat {
                            let (room, nick) = split_muc_from(&orig_from);
                            let _ = event_tx.send(XmppEvent::RoomMessage {
                                room, nick, body,
                            });
                        } else {
                            let mut forwarded_msg = Message::new(Some(orig_from.clone()));
                            forwarded_msg.type_ = orig_type;
                            forwarded_msg.bodies.insert(
                                xmpp_parsers::message::Lang::default(),
                                body,
                            );
                            let _ = event_tx.send(XmppEvent::Message(forwarded_msg, orig_from, stamp));
                        }
                    // MAM fin (завершение архива)?
                    } else if msg.payloads.iter().any(|el| el.is("fin", "urn:xmpp:mam:2")) {
                        tracing::debug!("MAM archive replay finished");
                        let _ = event_tx.send(XmppEvent::SearchResult {
                            query: None,
                            results: vec!["MAM: archive replay complete".into()],
                        });
                    // Carbons (XEP-0280) forwarded message?
                    } else if let Some((_direction, inner_msg, inner_from)) = extract_carbons(&msg) {
                        let body = inner_msg.bodies.get(
                            &xmpp_parsers::message::Lang::default()
                        ).cloned().unwrap_or_default();
                        store_incoming(history, local_jid, &inner_from.to_string(), &body);
                        // Carbons могут содержать delay, но пока не извлекаем
                        let _ = event_tx.send(XmppEvent::Message(inner_msg, inner_from, None));
                    } else {
                        let from = msg.from.clone()
                            .unwrap_or_else(default_jid);

                        // XEP-0184: входящее подтверждение доставки?
                        if let Some(receipt_id) = extract_receipt(&msg) {
                            let _ = event_tx.send(XmppEvent::MessageReceipt {
                                id: receipt_id,
                                from,
                            });
                            return true;
                        }

                        // XEP-0184: запрос подтверждения — отвечаем автоматически
                        if has_receipt_request(&msg) {
                            let receipt_id = msg.id.as_ref().map(|id| id.0.as_str());
                            send_receipt(client, &from, receipt_id).await;
                        }

                        // Chat State (XEP-0085) notification без body?
                        if msg.bodies.is_empty() {
                            if let Some(state) = extract_chat_state(&msg) {
                                let _ = event_tx.send(XmppEvent::ChatState { from, state });
                                return true;
                            }
                        }

                        // MUC groupchat message?
                        if msg.type_ == xmpp_parsers::message::MessageType::Groupchat {
                            let (room, nick) = split_muc_from(&from);
                            let body = msg.bodies.get(
                                &xmpp_parsers::message::Lang::default()
                            ).cloned().unwrap_or_default();
                            // Комнатное сообщение: в историю — только по log_muc
                            if stores_in_history(true, mam_config.log_muc) {
                                store_incoming(history, local_jid, &room, &body);
                            }
                            let _ = event_tx.send(XmppEvent::RoomMessage {
                                room, nick, body,
                            });
                        } else {
                            let body = msg.bodies.get(
                                &xmpp_parsers::message::Lang::default()
                            ).cloned().unwrap_or_default();
                            store_incoming(history, local_jid, &from.to_string(), &body);

                            // OX (XEP-0373): проверка подписи входящего сообщения
                            if let Some(ox_payload) = extract_ox_payload(&msg) {
                                if let Some(mgr) = ox_manager {
                                    let bare_from = from.to_bare();
                                    if let Some(armored_key) = ox_key_cache.get(&bare_from) {
                                        match OxManager::verify(armored_key, body.as_bytes(), &ox_payload) {
                                            Ok(true) => {
                                                tracing::debug!("OX signature valid from {bare_from}");
                                                let _ = event_tx.send(XmppEvent::OxSignature {
                                                    from: from.clone(),
                                                    valid: true,
                                                    fingerprint: mgr.fingerprint().ok(),
                                                });
                                            }
                                            Ok(false) => {
                                                tracing::warn!("OX signature INVALID from {bare_from}");
                                                let _ = event_tx.send(XmppEvent::OxSignature {
                                                    from: from.clone(),
                                                    valid: false,
                                                    fingerprint: mgr.fingerprint().ok(),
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

                            // Извлекаем настроение (XEP-0107) до перемещения msg/from
                            let mood = extract_mood(&msg);
                            let mood_from = from.clone();
                            let _ = event_tx.send(XmppEvent::Message(msg, from, None));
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

                    // MUC-присутствие опознаётся по нагрузке `muc#user` (или по
                    // тому, что мы состоим в комнате-отправителе), а не по одному
                    // лишь наличию ресурса.
                    let muc_item = extract_muc_item(&pres);
                    if presence_is_muc(&from, muc_item.is_some(), joined_rooms)
                        && pres.type_ != PresenceType::Error
                    {
                        let (room, nick) = split_muc_from(&from);
                        let available = pres.type_ == PresenceType::None;
                        let (jid, affiliation, role) =
                            muc_item.unwrap_or((None, None, None));
                        let _ = event_tx.send(XmppEvent::RoomPresence {
                            room, nick, available, jid, affiliation, role,
                        });
                    } else {
                        let _ = event_tx.send(XmppEvent::Presence(pres, from));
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
                            let err = xmpp_parsers::stanza_error::StanzaError::new(
                                xmpp_parsers::stanza_error::ErrorType::Cancel,
                                xmpp_parsers::stanza_error::DefinedCondition::ServiceUnavailable,
                                "en",
                                "Service unavailable",
                            );
                            let error_iq = Iq::from_error(id, err);
                            if let Err(e) = client.send_stanza(error_iq.into()).await {
                                tracing::error!("Failed to respond to IQ: {e}");
                            }
                        }
                        // Result/Error — пробрасываем в TUI (для MAM, disco)
                        other => {
                            let _ = event_tx.send(XmppEvent::Iq(other));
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
            let _ = event_tx.send(XmppEvent::OxStatus { active: false });
            false
        }
    }
}

/// Извлечь настроение из payload-элементов сообщения (XEP-0107).
/// Возвращает `Some((MoodVariant, optional_text))` если найден `<mood>` с MoodEnum-дочерним элементом.
/// Пустой `<mood/>` (сброс) возвращает `None` — TUI может очистить отображение при следующем событии.
fn extract_mood(msg: &Message) -> Option<(MoodVariant, Option<String>)> {
    for payload in &msg.payloads {
        if !payload.is("mood", ns::MOOD) {
            continue;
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
        return mood_variant.map(|m| (m, mood_text));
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

/// Отправить 1-на-1 сообщение с запросом подтверждения (XEP-0184).
/// Если `current_mood` установлен — добавляет `<mood>`-элемент (XEP-0107).
/// Если `ox_manager` установлен — подписывает тело сообщения (XEP-0373).
async fn send_message(client: &mut Client, to: &Jid, body: &str, current_mood: &Option<(MoodVariant, Option<String>)>, ox_manager: Option<&OxManager>) {
    let mut msg = Message::new(Some(to.clone()));
    msg.bodies.insert(Lang::default(), body.to_string());
    // Запрашиваем подтверждение доставки
    let receipt_req = minidom::Element::builder("request", "urn:xmpp:receipts")
        .build();
    msg.payloads.push(receipt_req);
    // Добавляем OX-подпись, если ключи есть
    if let Some(mgr) = ox_manager {
        if let Ok(sig) = mgr.sign(body.as_bytes()) {
            msg.payloads.push(build_ox_element(&sig));
        } else {
            tracing::warn!("OX signing failed for message to {to}");
        }
    }
    // Добавляем настроение, если установлено
    if let Some((mood, text)) = current_mood {
        msg.payloads.push(build_mood_element(mood, text));
    }
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send_stanza failed: {e}");
    }
}

/// Отправить chat state notification (XEP-0085).
async fn send_chat_state(client: &mut Client, to: &Jid, state: &str) {
    let ns = "http://jabber.org/protocol/chatstates";
    let payload = minidom::Element::builder(state, ns).build();
    let mut msg = Message::new(Some(to.clone()));
    msg.payloads.push(payload);
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send chat state failed: {e}");
    }
}

/// Jid по умолчанию (для сообщений без from).
fn default_jid() -> Jid {
    Jid::from(
        BareJid::from_str("unknown@invalid")
            .expect("static JID is valid"),
    )
}

/// Разобрать MUC JID (room@conference/nick) на комнату и ник.
fn split_muc_from(from: &Jid) -> (String, String) {
    let room = from.to_bare().to_string();
    let nick = from.resource()
        .map(|r| r.to_string())
        .unwrap_or_else(|| "?".into());
    (room, nick)
}

/// Нагрузка `muc#user` в presence'е (XEP-0045 §8.5): `jid`/`affiliation`/`role`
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

/// Относится ли presence к присутствию участника комнаты (XEP-0045)?
///
/// Признак — нагрузка `muc#user` либо членство в комнате-отправителе, и
/// обязательно ресурс (ник оккупанта). Само по себе наличие ресурса признаком
/// не было и не является: `<presence from='иван@example.org/телефон'/>` — это
/// девайс обычного контакта, а раньше такой стенз записывался в комнату
/// `иван@example.org` с участником `телефон`. Presence от голого JID комнаты
/// (смена темы, анонс) участником тоже не является.
fn presence_is_muc(
    from: &Jid,
    has_muc_payload: bool,
    joined_rooms: &HashSet<BareJid>,
) -> bool {
    from.resource().is_some()
        && (has_muc_payload || joined_rooms.contains(&from.to_bare()))
}

/// Запросить MAM-архив (XEP-0313).
///
/// Учитывает настройки из `MamConfig`: enabled, since, max_stanzas, log_muc.
/// Формирует RSM-пагинацию (XEP-0059) если `max_stanzas > 0`.
async fn request_mam(client: &mut Client, cfg: &crate::config::MamConfig, local_bare: &BareJid) -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{SystemTime, UNIX_EPOCH};
    use time::OffsetDateTime;

    let start_str = if let Some(ref since_str) = cfg.since {
        since_str.clone()
    } else {
        // По умолчанию — последние 24 часа
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)?;
        let since = now - std::time::Duration::from_secs(24 * 3600);
        let since_dt = OffsetDateTime::from_unix_timestamp(since.as_secs() as i64)?;
        since_dt.format(&time::format_description::well_known::Rfc3339)?
    };

    let mut query_xml = format!(
        r#"<query xmlns='urn:xmpp:mam:2'>
  <x xmlns='jabber:x:data' type='submit'>
    <field var='FORM_TYPE'><value>urn:xmpp:mam:2</value></field>
    <field var='start'><value>{start_str}</value></field>
  </x>"#
    );

    // RSM paging (XEP-0059)
    if cfg.max_stanzas > 0 {
        query_xml.push_str(&format!(
            r#"  <set xmlns='http://jabber.org/protocol/rsm'>
    <max>{max}</max>
  </set>"#,
            max = cfg.max_stanzas,
        ));
    }

    query_xml.push_str("</query>");

    let query: minidom::Element = query_xml.parse()
        .map_err(|e: minidom::error::Error| format!("MAM query parse error: {e}"))?;

    let header = IqHeader {
        from: None,
        to: Some(local_bare.clone().into()),
        id: format!("mam-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
    };
    let iq = Iq::assemble(header, IqPayload::Get(query));
    client.send_stanza(iq.into()).await?;
    tracing::info!("MAM query sent (since {start_str})");
    Ok(())
}

/// Писать ли сообщение в историю. `mam.log_muc = false` (по умолчанию)
/// оставляет в БД только личные: комнатный флуд занимает FTS5-индекс и
/// всплывает в `/search` по личному разговору.
fn stores_in_history(groupchat: bool, log_muc: bool) -> bool {
    !groupchat || log_muc
}

/// Сохранить входящее сообщение в историю.
fn store_incoming(history: &Arc<Mutex<History>>, local: &str, remote: &str, body: &str) {
    if body.is_empty() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    if let Ok(h) = history.lock() {
        let _ = h.insert(local, remote, body, Direction::Incoming, now);
    }
}

/// Сохранить исходящее сообщение в историю.
fn store_outgoing(history: &Arc<Mutex<History>>, local: &str, remote: &str, body: &str) {
    if body.is_empty() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    if let Ok(h) = history.lock() {
        let _ = h.insert(local, remote, body, Direction::Outgoing, now);
    }
}

/// Извлечь forwarded-сообщение из MAM-обёртки.
///
/// MAM-архивные сообщения приходят как `<message>` с
/// `<result xmlns='urn:xmpp:mam:2'>` → `<forwarded xmlns='urn:xmpp:forward:0'>`
/// → `<message xmlns='jabber:client'>`. Извлекаем from, type, body и
/// оригинальный timestamp из `<delay xmlns='urn:xmpp:delay' stamp='...'/>`.
///
/// Если внутри `<forwarded>` найден `<stanza-id xmlns='urn:xmpp:sid:0'>`,
/// он логируется (для будущей дедупликации).
fn extract_mam_forwarded(msg: &Message) -> Option<(xmpp_parsers::jid::Jid, xmpp_parsers::message::MessageType, String, Option<i64>)> {
    for el in &msg.payloads {
        if el.is("result", "urn:xmpp:mam:2") {
            for child in el.children() {
                if child.is("forwarded", "urn:xmpp:forward:0") {
                    // Извлекаем delay timestamp (XEP-0203) до внутреннего сообщения
                    let stamp = child.children()
                        .find(|e| e.is("delay", "urn:xmpp:delay"))
                        .and_then(|e| e.attr("stamp"))
                        .and_then(parse_xep0082_stamp);

                    // Stanza-id (XEP-0359) для дедупликации — пока только лог
                    if let Some(sid) = child.children()
                        .find(|e| e.is("stanza-id", "urn:xmpp:sid:0"))
                        .and_then(|e| e.attr("id"))
                    {
                        tracing::debug!("MAM stanza-id: {sid}");
                    }

                    for msg_el in child.children() {
                        if msg_el.is("message", "jabber:client") {
                            let from_str = msg_el.attr("from")?;
                            let from = xmpp_parsers::jid::Jid::from_str(from_str).ok()?;
                            let msg_type = msg_el.attr("type")
                                .and_then(|s| s.parse::<xmpp_parsers::message::MessageType>().ok())
                                .unwrap_or(xmpp_parsers::message::MessageType::Normal);
                            let body = msg_el.children()
                                .find(|e| e.is("body", "jabber:client"))
                                .map(|e| e.text())
                                .unwrap_or_default();
                            return Some((from, msg_type, body, stamp));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Опубликовать OX публичный ключ через PEP (XEP-0373 §4).
///
/// Публикует ключ в узел `urn:xmpp:openpgp:0:public-keys:{fingerprint}`.
async fn publish_ox_key(client: &mut Client, mgr: &OxManager) {
    use xmpp_parsers::iq::{Iq, IqHeader, IqPayload};
    use xmpp_parsers::openpgp::{PubKey, PubKeyData};
    use xmpp_parsers::pubsub::pubsub::{Item as PubItem, Publish};
    use xmpp_parsers::pubsub::NodeName;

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

    let pubkey = PubKey {
        date: None,
        data: PubKeyData {
            data: armored.into_bytes(),
        },
    };
    let item = PubItem::new(None, None, Some(pubkey));
    let publish = Publish {
        node: NodeName(format!("{}:{fingerprint}", xmpp_parsers::ns::OX_PUBKEYS)),
        items: vec![item],
    };

    let pubsub_elem: minidom::Element = publish.into();
    let header = IqHeader {
        from: None,
        to: None, // PEP: to=empty means own server
        id: format!("ox-pub-{}", PING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
    };
    let iq = Iq::assemble(header, IqPayload::Set(pubsub_elem));
    if let Err(e) = client.send_stanza(iq.into()).await {
        tracing::error!("OX key publish failed: {e}");
    } else {
        tracing::info!("OX public key published (fpr: {fingerprint})");
    }
}

/// Парсинг XEP-0082 timestamp (ISO 8601, `CCYY-MM-DDThh:mm:ssZ`) в Unix timestamp.
fn parse_xep0082_stamp(s: &str) -> Option<i64> {
    // Формат: 2020-01-01T12:00:00Z (20 символов + maybe fractional)
    if s.len() < 20 || !s.ends_with('Z') {
        return None;
    }
    // Отрезаем возможные милисекунды перед Z: 2020-01-01T12:00:00.123Z
    let base = if s.as_bytes().get(19) == Some(&b'.') {
        &s[..19]
    } else if s.as_bytes().get(19) != Some(&b'Z') {
        return None; // формат не опознан
    } else {
        &s[..19]
    };
    if base.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let year: i32 = base[0..4].parse().ok()?;
    let month: u8 = base[5..7].parse().ok()?;
    let day: u8 = base[8..10].parse().ok()?;
    let hour: u8 = base[11..13].parse().ok()?;
    let minute: u8 = base[14..16].parse().ok()?;
    let sec: u8 = base[17..19].parse().ok()?;

    let date = time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()?;
    let time = time::Time::from_hms(hour, minute, sec).ok()?;
    let dt = time::OffsetDateTime::new_in_offset(date, time, time::UtcOffset::UTC);
    Some(dt.unix_timestamp())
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

/// Извлечь carbons-пересланное сообщение.
///
/// Carbons (XEP-0280) оборачивает сообщения с других ресурсов:
/// `<message>` → `<received xmlns='urn:xmpp:carbons:2'>` | `<sent xmlns='urn:xmpp:carbons:2'>`
/// → `<forwarded xmlns='urn:xmpp:forward:0'>` → `<message xmlns='jabber:client'>`.
///
/// Возвращает `(sent_or_received, оригинальное_Message, оригинальный_JID)`.
fn extract_carbons(msg: &Message) -> Option<(&str, Message, xmpp_parsers::jid::Jid)> {
    let carbons_ns = "urn:xmpp:carbons:2";
    for el in &msg.payloads {
        let direction = if el.is("received", carbons_ns) {
            "received"
        } else if el.is("sent", carbons_ns) {
            "sent"
        } else {
            continue;
        };
        for child in el.children() {
            if child.is("forwarded", "urn:xmpp:forward:0") {
                for msg_el in child.children() {
                    if msg_el.is("message", "jabber:client") {
                        let from_str = msg_el.attr("from")
                            .or_else(|| msg_el.attr("to"))?;
                        let from = xmpp_parsers::jid::Jid::from_str(from_str).ok()?;
                        if let Ok(inner_msg) = Message::try_from(msg_el.clone()) {
                            return Some((direction, inner_msg, from));
                        }
                    }
                }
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

/// XEP-0184: проверить, содержит ли сообщение запрос подтверждения.
fn has_receipt_request(msg: &Message) -> bool {
    let ns = "urn:xmpp:receipts";
    msg.payloads.iter().any(|el| el.is("request", ns))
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

/// XEP-0184: отправить подтверждение доставки.
async fn send_receipt(client: &mut Client, to: &Jid, msg_id: Option<&str>) {
    let ns = "urn:xmpp:receipts";
    let xml = if let Some(id) = msg_id {
        format!(r#"<received xmlns="{ns}" id="{id}"/>"#)
    } else {
        format!(r#"<received xmlns="{ns}"/>"#)
    };
    let payload: minidom::Element = xml.parse()
        .expect("valid receipt XML");
    let mut msg = Message::new(Some(to.clone()));
    msg.payloads.push(payload);
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send receipt failed: {e}");
    }
}

/// Форматировать Unix-таймстамп как HH:MM (UTC).
fn format_ts(timestamp: i64) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(timestamp) else {
        return "--:--".into();
    };
    format!("{:02}:{:02}", dt.hour(), dt.minute())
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
    // resolve_password
    // -----------------------------------------------------------------------

    #[test]
    fn test_resolve_password_echo() {
        let cmd = vec!["echo".into(), "my_secret".into()];
        let pwd = resolve_password(&cmd).expect("echo should work");
        assert_eq!(pwd, "my_secret");
    }

    #[test]
    fn test_resolve_password_echo_multiline() {
        let cmd = vec!["echo".into(), "-e".into(), "pass1\\npass2".into()];
        // echo -e adds a trailing newline; resolve_password trims
        let pwd = resolve_password(&cmd).expect("echo -e should work");
        assert_eq!(pwd, "pass1\npass2");
    }

    #[test]
    fn test_resolve_password_empty() {
        let cmd: Vec<String> = vec![];
        let err = resolve_password(&cmd).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("empty"), "error should mention empty: {msg}");
    }

    #[test]
    fn test_resolve_password_nonexistent() {
        let cmd = vec!["/nonexistent/command_xyzzy".into()];
        let err = resolve_password(&cmd);
        assert!(err.is_err(), "nonexistent command should fail");
    }

    #[test]
    fn test_resolve_password_failed_status() {
        let cmd = vec!["false".into()]; // false exits with 1
        let err = resolve_password(&cmd).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("exited with"), "error should mention exit status: {msg}");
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
    #[allow(dead_code)]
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
            nick: "test".into(),
        };
        let s = format!("{cmd:?}");
        assert!(s.contains("JoinRoom"));
        assert!(s.contains("room@conference.t"));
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

    /// Построить MAM-сообщение-обёртку для тестов.
    fn make_mam_message(
        from: &str,
        inner_from: &str,
        inner_type: &str,
        body: &str,
    ) -> Message {
        use xmpp_parsers::message::MessageType;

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
        let (orig_from, orig_type, body, stamp) = result;
        assert_eq!(orig_from.to_string(), "alice@example.org/resource");
        assert_eq!(orig_type, xmpp_parsers::message::MessageType::Chat);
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
        let (orig_from, orig_type, body, stamp) = result;
        assert_eq!(orig_from.to_string(), "room@conference.test/nick123");
        assert_eq!(orig_type, xmpp_parsers::message::MessageType::Groupchat);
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
        let (_, _, _, stamp) = result;
        assert!(stamp.is_none(), "no delay element means no stamp");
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
        let xml = format!(
            r#"<message xmlns='jabber:client' from='user@example.org/res' type='chat'>
  <{direction} xmlns='urn:xmpp:carbons:2'>
    <forwarded xmlns='urn:xmpp:forward:0'>
      <message xmlns='jabber:client' from='{inner_from}' type='chat'>
        <body>{inner_body}</body>
      </message>
    </forwarded>
  </{direction}>
</message>"#
        );
        let elem: minidom::Element = xml.parse().expect("valid carbons XML");
        let stanza = xmpp_parsers::stanza::Stanza::try_from(elem)
            .expect("valid Stanza from carbons XML");
        Message::try_from(stanza).expect("valid Message from carbons XML")
    }

    #[test]
    fn test_extract_carbons_received() {
        let msg = make_carbons_message(
            "received",
            "alice@example.org/phone",
            "Hello from phone!",
        );
        let result = extract_carbons(&msg).expect("should extract carbons");
        let (direction, inner_msg, inner_from) = result;
        assert_eq!(direction, "received");
        assert_eq!(inner_from.to_string(), "alice@example.org/phone");
        let body = inner_msg.bodies.get(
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
        let result = extract_carbons(&msg).expect("should extract carbons");
        let (direction, inner_msg, inner_from) = result;
        assert_eq!(direction, "sent");
        assert_eq!(inner_from.to_string(), "bob@example.org/laptop");
        let body = inner_msg.bodies.get(
            &xmpp_parsers::message::Lang::default()
        ).map(|s| s.as_str()).unwrap_or("");
        assert_eq!(body, "Sent from laptop");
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
        };

        let (_hist, _dir) = mock_history();
        let (client, mut _rx) = XmppClient::spawn(account, "test-password".into(), _hist);

        // Проверяем, что канал команд жив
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
        };

        let (_hist, _dir) = mock_history();
        let (_client, mut rx) = XmppClient::spawn(account, "test-password".into(), _hist);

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
    // History integration tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_store_incoming() {
        let dir = TempDir::with_prefix("xmpp-tui-store-incoming-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_incoming(&history, "me@test", "them@test", "hello!");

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

        store_outgoing(&history, "me@test", "them@test", "hey there");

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

        store_incoming(&history, "me@test", "them@test", "");
        store_outgoing(&history, "me@test", "them@test", "");

        let h = history.lock().unwrap();
        let msgs = h.recent("them@test", 10).unwrap();
        assert!(msgs.is_empty(), "empty bodies should not be stored");
    }

    #[test]
    fn test_store_multiple_messages() {
        let dir = TempDir::with_prefix("xmpp-tui-store-multi-").unwrap();
        let history = Arc::new(Mutex::new(History::open_at(dir.path()).unwrap()));

        store_incoming(&history, "me@test", "them@test", "first");
        store_outgoing(&history, "me@test", "them@test", "second");
        store_incoming(&history, "me@test", "them@test", "third");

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
        let net = NetworkConfig { server: None, port: Some(6222), tls: TlsPolicy::Required };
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

    #[test]
    fn test_stores_in_history_respects_log_muc() {
        assert!(stores_in_history(false, false), "личное пишется всегда");
        assert!(stores_in_history(true, true), "комнатное — по флагу");
        assert!(!stores_in_history(true, false), "log_muc=false отсекает MUC");
    }

    #[test]
    fn test_warn_about_tls_required_is_silent() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        warn_about_tls(&TlsPolicy::Required, &tx);
        assert!(rx.try_recv().is_err(), "про required молчим");
        warn_about_tls(&TlsPolicy::Disabled, &tx);
        match rx.try_recv().expect("disabled обязан предупреждать") {
            XmppEvent::Error(msg) => assert!(msg.contains("NOT encrypted"), "{msg}"),
            other => panic!("ожидался Error, получен {other:?}"),
        }
    }

    #[test]
    fn test_warn_about_tls_opportunistic_reports_no_fallback() {
        let (tx, mut rx) = mpsc::unbounded_channel::<XmppEvent>();
        warn_about_tls(&TlsPolicy::Opportunistic, &tx);
        match rx.try_recv().expect("opportunistic обязан предупреждать") {
            XmppEvent::Error(msg) => assert!(msg.contains("plaintext fallback"), "{msg}"),
            other => panic!("ожидался Error, получен {other:?}"),
        }
    }
}
