//! XMPP-ядро: подключение, SASL, приём/отправка станз.
//!
//! Использует tokio-xmpp 6.0.0 — низкоуровневый XMPP-стек.
//! Цикл событий: client.next().await → Event::Online | Stanza | Disconnected.
//!
//! Ссылки:
//!   - echo_bot.rs: https://gitlab.com/xmpp-rs/xmpp-rs/-/blob/main/tokio-xmpp/examples/echo_bot.rs
//!   - docs: https://docs.rs/tokio-xmpp/6.0.0/tokio_xmpp/

use futures::stream::StreamExt;
use std::str::FromStr;
use tokio::sync::mpsc;
use tokio_xmpp::{Client, Event};
use xmpp_parsers::{
    iq::Iq,
    jid::{BareJid, Jid},
    message::{Lang, Message},
    presence::{Presence, Show as PresenceShow, Type as PresenceType},
    stanza::Stanza,
};

use crate::config::AccountConfig;

// ---------------------------------------------------------------------------
// События для TUI
// ---------------------------------------------------------------------------

/// Событие XMPP, поступающее в TUI.
#[derive(Debug)]
pub enum XmppEvent {
    Connected { jid: String },
    Disconnected(String),
    Message(Message, Jid),
    Presence(Presence, Jid),
    Iq(Iq),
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
    Disconnect,
}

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
    ) -> (Self, mpsc::UnboundedReceiver<XmppEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            if let Err(e) = run(account, &event_tx, cmd_rx).await {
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

/// Основной цикл XMPP-соединения.
///
/// 1. Получает пароль
/// 2. Создаёт `Client::new(bare_jid, password)` — без `?`, без `.await`
/// 3. В цикле обрабатывает события и команды
async fn run(
    account: AccountConfig,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
    mut cmd_rx: mpsc::UnboundedReceiver<XmppCommand>,
) -> Result<(), Box<dyn std::error::Error>> {
    let password = resolve_password(&account.password_command)?;
    let bare_jid: BareJid = account.jid.parse()?;

    // Client::new() — НЕ возвращает Result, просто создаёт клиента
    // Он сам делает DNS (happy eyeballs), TLS (StartTLS), SASL, bind.
    let mut client = Client::new(bare_jid, password);

    tracing::info!("Connecting as {}", account.jid);

    // Цикл событий: XMPP-события + команды из TUI
    loop {
        tokio::select! {
            event = client.next() => {
                match event {
                    Some(event) => {
                        if !handle_event(event, &mut client, event_tx).await {
                            break; // Disconnected
                        }
                    }
                    None => {
                        tracing::info!("XMPP stream ended");
                        let _ = event_tx.send(XmppEvent::Disconnected(
                            "Stream ended".into()
                        ));
                        break;
                    }
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(XmppCommand::SendMessage { to, body }) => {
                        send_message(&mut client, &to, &body).await;
                    }
                    Some(XmppCommand::SendStanza(stanza)) => {
                        if let Err(e) = client.send_stanza(stanza).await {
                            tracing::error!("send_stanza failed: {e}");
                        }
                    }
                    Some(XmppCommand::Disconnect) | None => {
                        client.send_end().await?;
                        let _ = event_tx.send(XmppEvent::Disconnected(
                            "Shutting down".into()
                        ));
                        break;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Обработать событие от tokio-xmpp. Возвращает true, если поток жив.
async fn handle_event(
    event: Event,
    client: &mut Client,
    event_tx: &mpsc::UnboundedSender<XmppEvent>,
) -> bool {
    match event {
        Event::Online { bound_jid, .. } => {
            let _ = event_tx.send(XmppEvent::Connected {
                jid: bound_jid.to_string(),
            });
            tracing::info!("Online as {bound_jid}");

            // Отправляем присутствие «available для чата»
            let mut pres = Presence::new(PresenceType::None);
            pres.show = Some(PresenceShow::Chat);
            if let Err(e) = client.send_stanza(pres.into()).await {
                tracing::error!("Failed to send presence: {e}");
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
                    let from = msg.from.clone()
                        .unwrap_or_else(|| default_jid());
                    let _ = event_tx.send(XmppEvent::Message(msg, from));
                }
                Stanza::Presence(pres) => {
                    let from = pres.from.clone()
                        .unwrap_or_else(|| default_jid());
                    let _ = event_tx.send(XmppEvent::Presence(pres, from));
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
            false
        }
    }
}

/// Отправить 1-на-1 сообщение.
async fn send_message(client: &mut Client, to: &Jid, body: &str) {
    let mut msg = Message::new(Some(to.clone()));
    msg.bodies.insert(Lang::default(), body.to_string());
    if let Err(e) = client.send_stanza(msg.into()).await {
        tracing::error!("send_stanza failed: {e}");
    }
}

/// Jid по умолчанию (для сообщений без from).
fn default_jid() -> Jid {
    Jid::from(
        BareJid::from_str("unknown@invalid")
            .expect("static JID is valid"),
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AuthConfig, NetworkConfig};
    use std::str::FromStr;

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
    // XmppClient::spawn — каналы
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_spawn_creates_channels() {
        let account = AccountConfig {
            jid: "test@invalid".into(),
            password_command: vec!["/nonexistent".into()],
            resource: None,
            nick: None,
            network: NetworkConfig::default(),
            auth: AuthConfig::default(),
        };

        let (client, mut rx) = XmppClient::spawn(account);

        // cmd_tx должен быть жив
        assert!(client.cmd_tx.send(XmppCommand::Disconnect).is_ok());

        // Должно прийти Error или Disconnected (зависит от тайминга задачи)
        // Ждём с таймаутом, чтобы тест не завис
        let event = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            rx.recv(),
        ).await;

        match event {
            Ok(Some(XmppEvent::Error(_))) => {} // OK — password_command не нашёлся
            Ok(Some(XmppEvent::Disconnected(_))) => {} // OK — в некоторых случаях
            Ok(Some(other)) => panic!("unexpected event: {other:?}"),
            Ok(None) => panic!("channel closed before event"),
            Err(_) => panic!("timeout waiting for event"),
        }
    }

    #[tokio::test]
    async fn test_spawn_invalid_jid() {
        let account = AccountConfig {
            jid: "not a valid jid at all".into(),
            password_command: vec!["echo".into(), "pwd".into()],
            resource: None,
            nick: None,
            network: NetworkConfig::default(),
            auth: AuthConfig::default(),
        };

        let (_client, mut rx) = XmppClient::spawn(account);

        let event = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            rx.recv(),
        ).await;

        match event {
            Ok(Some(XmppEvent::Error(ref msg))) => {
                // idna validation rejects "not a valid jid at all"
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
}
