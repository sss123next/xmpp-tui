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
    Error(String),
}

// ---------------------------------------------------------------------------
// Команды управления XMPP-соединением
// ---------------------------------------------------------------------------

/// Команда из TUI в XMPP-задачу.
#[derive(Debug)]
pub enum XmppCommand {
    SendMessage { to: Jid, body: String },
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
                Stanza::Iq(_) => {
                    // IQ игнорируем в M0 — позже обработаем disco, MAM, etc.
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
